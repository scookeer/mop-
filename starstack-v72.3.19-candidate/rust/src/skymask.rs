//! 天空蒙版估计 — Java 版 SkyMask 的逐式移植。

use crate::detector::{gaussian_blur31, resize_bilinear, Star};

#[derive(Debug, Clone)]
pub struct Model {
    pub horizon: Vec<f32>,
    pub all_sky: bool,
    pub w: i32,
    pub h: i32,
    pub median_horizon: f32,
    pub cell_mask: Option<Vec<f32>>,
    pub cell: i32,
    pub gw: i32,
    pub gh: i32,
    /// 假星门控已触发 (边界填实介入): 雕刻/剪影因子据此启用
    /// 亮度梯度外推, 正常地景恒为 false, 锚产物不受影响。
    pub boundary_fill: bool,
}

/// R44: 默认启用 Sequator 风格平滑连续地平线蒙版（跳过易产生方块的粗格子 cell_mask 与激进暗带雕刻）。
/// 如需回退旧行为进行 A/B 对比，设置环境变量 SF_LEGACY_CELL_MASK=1。
/// R51: DP 全局最优连续山脊线开关 (默认开; SF_DP_HORIZON=0 回退 R50 逐列扫描)。
pub fn dp_horizon_enabled() -> bool {
    std::env::var("SF_DP_HORIZON").map(|v| v != "0").unwrap_or(true)
}

/// R51: Guided Filter 边缘吸附开关 (默认开; SF_GUIDED_FILTER=0 关闭)。
pub fn guided_filter_enabled() -> bool {
    std::env::var("SF_GUIDED_FILTER").map(|v| v != "0").unwrap_or(true)
}

/// v68.28: AI 地景抠图融合 v2 总开关 (默认开)。
/// SF_MASK_V2=0 精确回 v68.27 口径: semantic 只在 DP 脊线过渡带 gate 融合、
/// guided 仅 AI 开时在 motion 前跑 (预览 snap 内+融合后双重)、motion ds=4
/// 点采样全图覆写、色度豁免阈值 mk<=0。v2 口径见 fuse_semantic_prior_v2 /
/// linear::masks::refine_mask_with_motion_s / guided_params。
pub fn mask_v2_enabled() -> bool {
    std::env::var("SF_MASK_V2").map(|v| v != "0").unwrap_or(true)
}

/// v68.28: guided 参数统一口径。v2: r=3/eps=0.002 (审计 §2.6 离线模拟:
/// 冠区过渡像素 r6/eps0.008 为 4.6%、r3/eps0.002 为 3.3%), 且 guided 移到
/// 融合最后一步、AI 开/关都跑、预览/堆栈同参。旧口径 r=6/eps=0.008。
/// SF_GUIDED_R / SF_GUIDED_EPS 可扫参 (设了即覆盖, 不再是旧口径)。
pub fn guided_params() -> (i32, f32) {
    let (dr, de) = if mask_v2_enabled() { (3, 0.002) } else { (6, 0.008) };
    let r = std::env::var("SF_GUIDED_R").ok().and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(dr).clamp(1, 16);
    let e = std::env::var("SF_GUIDED_EPS").ok().and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0).unwrap_or(de);
    (r, e)
}

/// v68.28: semantic 融合权重默认值全链统一 0.35 (UI/NativeEngine/job 预览/
/// job 堆栈; 旧 0.35/0.55/0.65/0.55 四处不一致)。SF_MASK_V2=0 时 job 侧
/// 仍用旧默认值, 保旧口径逐字节 (显式传 weight 时两口径都以 spec 为准)。
pub const SEMANTIC_WEIGHT_DEFAULT: f32 = 0.35;

/// v68.28: motion 证据网格 (ds 下采样), 供 semantic 全域约束做反证否决:
/// motion 高置信判天空处不许 semantic 地面 cap 把蒙版压下去, 反之亦然。
#[derive(Clone)]
pub struct MotionEvidence {
    pub ds: i32,
    pub gw: i32,
    pub gh: i32,
    pub score: Vec<f32>, // [-1,1], 正=天空
    pub conf: Vec<f32>,  // [0,1]
}

impl MotionEvidence {
    /// 双线性采样 (x,y) 全分坐标处的 (score, conf)。
    pub fn sample(&self, x: i32, y: i32) -> (f32, f32) {
        if self.gw <= 0 || self.gh <= 0 || self.ds <= 0
            || self.score.len() != (self.gw as usize) * (self.gh as usize)
            || self.conf.len() != self.score.len()
        {
            return (0.0, 0.0);
        }
        let fx = ((x as f32) / (self.ds as f32)).clamp(0.0, (self.gw - 1) as f32);
        let fy = ((y as f32) / (self.ds as f32)).clamp(0.0, (self.gh - 1) as f32);
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let x1 = (x0 + 1).min(self.gw - 1);
        let y1 = (y0 + 1).min(self.gh - 1);
        let wx = fx - x0 as f32;
        let wy = fy - y0 as f32;
        let gw = self.gw as usize;
        let bilin = |g: &[f32]| -> f32 {
            let v00 = g[(y0 as usize) * gw + x0 as usize];
            let v01 = g[(y0 as usize) * gw + x1 as usize];
            let v10 = g[(y1 as usize) * gw + x0 as usize];
            let v11 = g[(y1 as usize) * gw + x1 as usize];
            (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy)
                + (v10 * (1.0 - wx) + v11 * wx) * wy
        };
        (bilin(&self.score), bilin(&self.conf))
    }
}

pub fn legacy_cell_mask_enabled() -> bool {
    std::env::var("SF_LEGACY_CELL_MASK").map(|v| v == "1").unwrap_or(false)
}

/// 银河核下三角修复开关 (env A/B, 默认开)。
pub fn triangle_fix_enabled() -> bool {
    std::env::var("SF_MASK_TRIANGLE_FIX").map(|v| v != "0").unwrap_or(true)
}

/// 雕刻阈值梯度外推的最大降幅 (gamma8 标尺, env A/B)。
/// 全量外推会把近山脊天空全放进堆栈+梯度拉平, 过减成暗带;
/// 封顶后只削掉冻结三角的上沿, 与蒙版下移配合。
pub fn triangle_carve_drop() -> f32 {
    std::env::var("SF_MASK_TRIANGLE_CARVE_DROP")
        .ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(20.0).clamp(0.0, 40.0)
}

impl Model {
    pub fn is_sky_star(&self, x: f32, y: f32, margin_px: f32) -> bool {
        if self.all_sky {
            return true;
        }
        if self.w <= 0 || self.h <= 0 || self.horizon.len() != self.w as usize
            || !x.is_finite() || !y.is_finite() || !margin_px.is_finite()
        {
            return false;
        }
        let xi = (x.round() as i32).clamp(0, self.w - 1);
        let horizon = self.horizon[xi as usize];
        horizon.is_finite() && y < horizon + margin_px
    }
}

fn empty_model(w: i32, h: i32, all_sky: bool) -> Model {
    // Invalid requests must not turn into an enormous fallback allocation.
    let safe_w = if w > 0 && w <= 100_000 { w } else { 0 };
    let safe_h = if h > 0 && h <= 100_000 { h } else { 0 };
    Model {
        horizon: vec![safe_h as f32; safe_w as usize],
        all_sky,
        w: safe_w,
        h: safe_h,
        median_horizon: safe_h as f32,
        cell_mask: None,
        cell: 0,
        gw: 0,
        gh: 0,
        boundary_fill: false,
    }
}

fn checked_mask_pixels(w: i32, h: i32) -> Option<usize> {
    if w <= 0 || h <= 0 || w > 100_000 || h > 100_000 { return None; }
    let n = (w as usize).checked_mul(h as usize)?;
    if n > 250_000_000 { return None; }
    Some(n)
}

/// Estimate a landscape/sky boundary. Invalid dimensions or unreasonably large
/// images return a harmless empty model rather than allocating or indexing.
pub fn estimate(stars: &[Star], w: i32, h: i32) -> Model {
    if checked_mask_pixels(w, h).is_none() {
        return empty_model(w, h, false);
    }
    let mut m = Model {
        horizon: Vec::new(),
        all_sky: false,
        w,
        h,
        median_horizon: 0.0,
        cell_mask: None,
        cell: 0,
        gw: 0,
        gh: 0,
        boundary_fill: false,
    };
    let cell = 16.max(((w as f32) / 64.0).round() as i32);
    let gw = (w + cell - 1) / cell;
    let gh = (h + cell - 1) / cell;
    m.cell = cell;
    m.gw = gw;
    m.gh = gh;

    let grid_len = match (gw as usize).checked_mul(gh as usize) {
        Some(v) if v > 0 && v <= 16_000_000 => v,
        _ => return empty_model(w, h, false),
    };
    let mut pres0 = vec![false; grid_len];
    for s in stars {
        if !s.x.is_finite() || !s.y.is_finite() || s.x < 0.0 || s.y < 0.0
            || s.x >= w as f32 || s.y >= h as f32
        {
            continue;
        }
        let cx = (((s.x / (cell as f32)) as i32).clamp(0, gw - 1)) as usize;
        let cy = (((s.y / (cell as f32)) as i32).clamp(0, gh - 1)) as usize;
        pres0[cy * (gw as usize) + cx] = true;
    }
    let pres1 = dilate_b(&pres0, gw, gh);
    // 洪泛屏障膨胀半径随星点稀疏度自适应: 星少时固定 2 格屏障有间隙,
    // 地面洪泛会从星点间漏进天空 (2026-12-14 真实地景序列复现)。
    // 平均星间距 (格) 越大膨胀越多; 星密时保持原 2 格不变。
    let spacing = ((gw * gh) as f32 / stars.len().max(1) as f32).sqrt();
    let dilate_k = ((spacing * 0.75).ceil() as i32).clamp(2, 5);
    let mut pres2 = pres0.clone();
    for _ in 0..dilate_k {
        pres2 = dilate_b(&pres2, gw, gh);
    }

    // 平滑地平线曲线
    let mut col_h = vec![f32::NAN; gw as usize];
    for x in 0..gw {
        let mut lowest = -1i32;
        for y in 0..gh {
            if pres1[(y * gw + x) as usize] {
                lowest = y;
            }
        }
        if lowest >= 0 {
            col_h[x as usize] = ((lowest + 1) as f32) * (cell as f32) - 1.5 * (cell as f32);
        }
    }
    let valid_cnt = col_h.iter().filter(|v| !v.is_nan()).count();
    if valid_cnt == 0 {
        m.all_sky = true;
        m.horizon = vec![h as f32; w as usize];
        m.median_horizon = h as f32;
        return m;
    }
    fill_nan(&mut col_h);
    let mut sorted = col_h.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let global_med = sorted[(gw / 2) as usize];
    // 左、中、右三段都有不少列一直到画面最底部还有星 → 没有地景。
    // 纯天空照片底部因暗角星点稀疏, 只看中位地平线会误判出一条并不存在的地平线;
    // 要求三段同时满足, 是为了保住“只有一侧是山/树”的构图。
    let stars_reach_bottom = {
        let col_low: Vec<bool> = (0..gw)
            .map(|x| {
                (0..gh).rev().find(|&y| pres1[(y * gw + x) as usize]).map_or(false, |y| {
                    ((y + 1) as f32 - 1.5) * cell as f32 >= 0.94 * h as f32
                })
            })
            .collect();
        gw >= 6
            && col_low.chunks((col_low.len() + 2) / 3).all(|c| {
                c.iter().filter(|&&v| v).count() * 5 >= c.len()
            })
    };
    // 连贯地面段否决 (2026-12-23 真机 66 张 DNG 竖拍复现): 地景只占
    // 左下角一小块 (宽约三成、高约两成) 时, 左段仍有 >20% 列星点
    // 到底, stars_reach_bottom 三段全过 -> all_sky, 地景被整片吃掉。
    // 判据: 最低星点明显高于画面底 (<0.90h) 的列形成连贯段
    // (允许 2 列间隙), 段宽 >=12.5% 画面宽且段内中位 <0.88h,
    // 即存在真实地面, 否决 all_sky。纯天空暗角造成的零星无星列
    // 不连贯/中位贴底, 不触发。
    let coherent_ground = {
        let ground_col: Vec<bool> = col_h.iter().map(|&v| v < 0.90 * h as f32).collect();
        let (mut best, mut run, mut gap) = (0usize, 0usize, 0usize);
        let (mut best_lo, mut run_lo) = (0usize, 0usize);
        for (i, &g) in ground_col.iter().enumerate() {
            if g {
                if run == 0 { run_lo = i; }
                run += gap + 1;
                gap = 0;
                if run > best { best = run; best_lo = run_lo; }
            } else if run > 0 {
                gap += 1;
                if gap > 2 { run = 0; gap = 0; }
            }
        }
        if best >= ((gw as usize) / 8).max(8) {
            let mut seg: Vec<f32> = col_h[best_lo..(best_lo + best).min(col_h.len())].to_vec();
            seg.sort_by(|a, b| a.total_cmp(b));
            seg[seg.len() / 2] < 0.88 * h as f32
        } else {
            false
        }
    };
    m.all_sky = (global_med >= 0.96 * (h as f32) || stars_reach_bottom) && !coherent_ground;

    let mut filt = median_filter(&col_h, 4);
    let clamp_range = 0.22 * (h as f32);
    for x in 0..(gw as usize) {
        let d = filt[x] - global_med;
        if d > clamp_range {
            filt[x] = global_med + clamp_range;
        } else if d < -clamp_range {
            filt[x] = global_med - clamp_range;
        }
    }
    filt = moving_avg(&filt, 2);

    m.horizon = vec![0f32; w as usize];
    for x in 0..w {
        let fc = ((x as f32) + 0.5) / (cell as f32) - 0.5;
        let i1 = fc.floor() as i32;
        let frac = fc - (i1 as f32);
        let a = i1.clamp(0, gw - 1) as usize;
        let b = (i1 + 1).clamp(0, gw - 1) as usize;
        m.horizon[x as usize] = filt[a] * (1.0 - frac) + filt[b] * frac;
    }
    let mut hs = m.horizon.clone();
    hs.sort_by(|a, b| a.total_cmp(b));
    m.median_horizon = hs[(w / 2) as usize];
    if m.all_sky {
        m.horizon = vec![h as f32; w as usize];
        m.median_horizon = h as f32;
    }

    // 连通分类格子蒙版
    let mut flood = vec![false; (gw * gh) as usize];
    let mut stack: Vec<i32> = Vec::with_capacity((gw * gh) as usize);
    for x in 0..gw {
        let gi = ((gh - 1) * gw + x) as usize;
        if !flood[gi] {
            flood[gi] = true;
            stack.push(gi as i32);
        }
    }
    let top_barrier_rows = (gh / 25).max(1);
    while let Some(cur) = stack.pop() {
        let cx = cur % gw;
        let cy = cur / gw;
        let nb = [(cx - 1, cy), (cx + 1, cy), (cx, cy - 1), (cx, cy + 1)];
        for (qx, qy) in nb {
            if qx < 0 || qx >= gw || qy < top_barrier_rows || qy >= gh {
                continue;
            }
            let gi = (qy * gw + qx) as usize;
            if flood[gi] || pres2[gi] {
                continue;
            }
            flood[gi] = true;
            stack.push(gi as i32);
        }
    }
    let mut cell_mask = vec![0f32; (gw * gh) as usize];
    for gy in 0..gh {
        for gx in 0..gw {
            let gi = (gy * gw + gx) as usize;
            let cx_px = (gx * cell + cell / 2).min(w - 1);
            let cy_px = (gy * cell) as f32 + (cell as f32) / 2.0;
            let below_curve = cy_px > m.horizon[cx_px as usize] + 0.5 * (cell as f32);
            // 有星格强制天空只在地平线曲线以上成立: JPG 辉光区/地面伪影会被
            // 检成假星, 曲线以下强制天空会在地面里开出天空孤岛 (橙色矩形斑,
            // 2026-12-15 Small Tree JPG 复现), 合成时把对齐帧的地平线辉光带进来。
            if pres1[gi] && !below_curve {
                cell_mask[gi] = 1.0;
                continue;
            }
            cell_mask[gi] = if flood[gi] || below_curve { 0.0 } else { 1.0 };
        }
    }
    // 边界以下填实 + 地平线封顶 (2026-12-18 JPG 地景复现):
    // 地面灯光/近黑噪声被检成假星时, 每列最低星点把地平线拉到
    // 画面 92% (真实山脊 80%), 且假星格在地面里围出天空孤岛,
    // 堆栈时地面成块重影、灯光拖轨。洪泛边界本身贴合山脊
    // (中位 79.3%), 故以逐列持续地面边界为准: 边界以下一律
    // 地面, 地平线曲线不得低于边界+2格。树冠/前景列边界在
    // 前景顶部, 封顶只把曲线抬到前景顶, 蒙版本体不变。
    if !m.all_sky && std::env::var("SF_MASK_BOUNDARY_FILL").map(|v| v != "0").unwrap_or(true) {
        let mut boundary = vec![h as f32; gw as usize];
        for gx in 0..gw {
            for gy in 0..(gh - 2).max(0) {
                let (mut ground_n, mut total_n) = (0i32, 0i32);
                for yy in gy..(gy + 3).min(gh) {
                    for xx in (gx - 2).max(0)..(gx + 3).min(gw) {
                        total_n += 1;
                        if cell_mask[(yy * gw + xx) as usize] < 0.5 {
                            ground_n += 1;
                        }
                    }
                }
                if total_n > 0 && (ground_n as f32) >= 0.6 * (total_n as f32) {
                    boundary[gx as usize] = (gy * cell) as f32;
                    break;
                }
            }
        }
        // 只在地平线与洪泛边界中位差 >5% 画面高时才介入 (假星把
        // 地平线拉低的特征); 正常地景 (Small Tree/Farm 全量差
        // 约 1%) 完全不改, 锚产物逐字节不变。
        let mut bsorted = boundary.clone();
        bsorted.sort_by(|a, b| a.total_cmp(b));
        let boundary_med = bsorted[(gw / 2) as usize];
        if m.median_horizon - boundary_med > 0.05 * (h as f32) {
        m.boundary_fill = true;
        // 银河核下三角 (2026-12-18 镇安 111 张残留): 洪泛边界是
        // 星点可见断崖 (辉光/消光使近山脊天空检不出星), 系统性
        // 高于真实山脊约 3 格; 地面蒙版自断崖起冻结参考帧天空,
        // 成片在核下成淡色梯形块。地平线封顶 (边界+2格) 已近
        // 山脊, 故把高边界列 (边界不低于中位+2格的谷地列除外)
        // 的地面起始下移 shift 格对齐山脊 (资格: 边界 <= 中位+4格, 谷地列除外),
        // 下移带内的真实暗地面由剪影雕刻/因子再冻结。地平线
        // 曲线与中位不变。SF_MASK_TRIANGLE_SHIFT 可调格数 A/B。
        let shift = if triangle_fix_enabled() {
            std::env::var("SF_MASK_TRIANGLE_SHIFT")
                .ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(3).clamp(0, 6)
        } else { 0 };
        let elig_cells = std::env::var("SF_MASK_TRIANGLE_ELIG_CELLS")
            .ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(4.0).clamp(0.0, 10.0);
        let eff_boundary: Vec<f32> = boundary.iter().map(|&b| {
            if b <= boundary_med + elig_cells * (cell as f32) {
                b + (shift * cell) as f32
            } else { b }
        }).collect();
        // 下移带做宽羽化斜坡而非二值翻转: 处理后天空 (梯度拉平
        // 过减) 比冻结参考帧暗得多, 二值边界 either 淡三角 or
        // 暗带; 蒙版在 [边界-2格, 下移边界+1格] 内平滑过渡,
        // 合成与各后期按权重混合, 剖面单调。SF_MASK_TRIANGLE_RAMP=0
        // 回二值 A/B。
        let ramp = std::env::var("SF_MASK_TRIANGLE_RAMP")
            .map(|v| v != "0").unwrap_or(true);
        let ramp_top_cells = std::env::var("SF_MASK_TRIANGLE_RAMP_TOP_CELLS")
            .ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(2.0).clamp(0.0, 6.0);
        for gy in 0..gh {
            for gx in 0..gw {
                let eb = eff_boundary[gx as usize];
                let b = boundary[gx as usize];
                if eb > b && ramp {
                    let cy = (gy * cell) as f32 + (cell as f32) / 2.0;
                    let top = b - ramp_top_cells * (cell as f32);
                    let bot = eb + (cell as f32);
                    if cy <= top {
                        cell_mask[(gy * gw + gx) as usize] = 1.0;
                    } else if cy >= bot {
                        cell_mask[(gy * gw + gx) as usize] = 0.0;
                    } else {
                        let t = ((bot - cy) / (bot - top)).clamp(0.0, 1.0);
                        cell_mask[(gy * gw + gx) as usize] = t * t * (3.0 - 2.0 * t);
                    }
                } else if ((gy * cell) as f32) > eb + (cell as f32) {
                    cell_mask[(gy * gw + gx) as usize] = 0.0;
                } else if eb > b && ((gy + 1) * cell) as f32 <= eb {
                    cell_mask[(gy * gw + gx) as usize] = 1.0;
                }
            }
        }
        // R45: 严禁把原始离散格子 boundary[x/cell] 直接硬切进 m.horizon[x]。
        // 此前硬切会导致左右出现 cell 宽的矩形阶梯，且银河核下方无星区会鼓起巨大圆拱 (59690.jpg)。
        // 这里先按 boundary_med 裁剪极端上凸/下凹，再做中值+均值平滑并线性插值，最后对整条地平线二次平滑。
        let is_legacy = legacy_cell_mask_enabled();
        let up_lim = (if is_legacy { 0.04 } else { 0.015 }) * (h as f32);
        let dn_lim = (if is_legacy { 0.06 } else { 0.03 }) * (h as f32);
        let mut b_clean: Vec<f32> = boundary
            .iter()
            .map(|&v| v.clamp(boundary_med - up_lim, boundary_med + dn_lim))
            .collect();
        b_clean = median_filter(&b_clean, 4);
        b_clean = moving_avg(&b_clean, 3);
        for x in 0..w {
            let fc = ((x as f32) + 0.5) / (cell as f32) - 0.5;
            let i1 = fc.floor() as i32;
            let frac = fc - (i1 as f32);
            let a = i1.clamp(0, gw - 1) as usize;
            let b = (i1 + 1).clamp(0, gw - 1) as usize;
            let b_interp = b_clean[a] * (1.0 - frac) + b_clean[b] * frac;
            let cap = b_interp + 2.0 * (cell as f32);
            if m.horizon[x as usize] > cap {
                m.horizon[x as usize] = cap;
            }
        }
        if !is_legacy {
            // R46: 消除银河核下方因星点稀疏造成的整段上凸圆拱 (59694.jpg 中央约 12% 高度鼓包):
            // 仅在默认平滑模式下以整条地平线中位线做稳健夹紧，压平虚高鼓包后再做二次宽窗平滑。
            let mut h_mid = m.horizon.clone();
            h_mid.sort_by(|a, b| a.total_cmp(b));
            let med_h = h_mid[(w / 2) as usize];
            let clamp_up = 0.02 * (h as f32);
            let clamp_dn = 0.035 * (h as f32);
            for v in &mut m.horizon {
                *v = v.clamp(med_h - clamp_up, med_h + clamp_dn);
            }
            let smooth_hw = ((w / 16).max(24)).min((w / 4).max(24));
            m.horizon = moving_avg(&m.horizon, smooth_hw);
            m.horizon = moving_avg(&m.horizon, smooth_hw);
        }
        let mut hs = m.horizon.clone();
        hs.sort_by(|a, b| a.total_cmp(b));
        m.median_horizon = hs[(w / 2) as usize];
        }
    }
    let cell_mask = blur3f(&cell_mask, gw, gh);
    if let Ok(path) = std::env::var("SF_MASK_DUMP") {
        let mut txt = format!("w={} h={} cell={} gw={} gh={} stars={} median_horizon={}\n", w, h, cell, gw, gh, stars.len(), m.median_horizon);
        txt.push_str("counts=");
        let mut counts = vec![0u32; grid_len];
        for st in stars {
            if st.x >= 0.0 && st.y >= 0.0 && st.x < w as f32 && st.y < h as f32 {
                let cx = ((st.x / cell as f32) as i32).clamp(0, gw - 1) as usize;
                let cy = ((st.y / cell as f32) as i32).clamp(0, gh - 1) as usize;
                counts[cy * gw as usize + cx] += 1;
            }
        }
        txt.push_str(&counts.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","));
        txt.push_str("\ncell_mask=");
        txt.push_str(&cell_mask.iter().map(|v| format!("{:.3}", v)).collect::<Vec<_>>().join(","));
        txt.push_str("\nhorizon=");
        txt.push_str(&m.horizon.iter().map(|v| format!("{:.1}", v)).collect::<Vec<_>>().join(","));
        let _ = std::fs::write(path, txt);
    }
    m.cell_mask = Some(cell_mask);
    m
}

/// 天空蒙版覆盖率统计。该统计只用于诊断，不参与像素融合决策。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaskCoverage {
    pub sky_pixels: usize,
    pub ground_pixels: usize,
    pub transition_pixels: usize,
    pub invalid_pixels: usize,
}

impl MaskCoverage {
    pub fn total(self) -> usize {
        self.sky_pixels + self.ground_pixels + self.transition_pixels + self.invalid_pixels
    }

    pub fn percent(self, count: usize) -> f64 {
        if count == 0 { 0.0 } else { 100.0 * count as f64 / self.total() as f64 }
    }

    pub fn summary(self) -> String {
        let total = self.total();
        if total == 0 {
            return "天空蒙版覆盖：无数据".to_string();
        }
        format!(
            "天空蒙版覆盖：天空 {:.1}% / 过渡 {:.1}% / 地面 {:.1}%{}",
            self.percent(self.sky_pixels),
            self.percent(self.transition_pixels),
            self.percent(self.ground_pixels),
            if self.invalid_pixels > 0 { format!(" / 无效 {} px", self.invalid_pixels) } else { String::new() }
        )
    }
}

/// 统计天空、地面和羽化过渡区像素比例；非有限值单独计数。
pub fn coverage(mask: &[f32]) -> MaskCoverage {
    let mut out = MaskCoverage::default();
    for &value in mask {
        if !value.is_finite() {
            out.invalid_pixels += 1;
        } else if value >= 0.95 {
            out.sky_pixels += 1;
        } else if value <= 0.05 {
            out.ground_pixels += 1;
        } else {
            out.transition_pixels += 1;
        }
    }
    out
}

/// 光栅化蒙版: float[w*h], 1 = 纯天空, 0 = 纯地面。
pub fn rasterize(m: &Model, offset_px: i32, feather_px: f32) -> Vec<f32> {
    let (w, h) = (m.w, m.h);
    let pixels = match checked_mask_pixels(w, h) {
        Some(v) if m.horizon.len() == w as usize && m.horizon.iter().all(|x| x.is_finite()) => v,
        _ => return Vec::new(),
    };
    let mut mask = vec![0f32; pixels];
    if m.all_sky {
        return vec![1f32; (w * h) as usize];
    }
    if let Some(cm) = m.cell_mask.as_ref().filter(|_| legacy_cell_mask_enabled()) {
        let (cell, gw, gh) = (m.cell, m.gw, m.gh);
        let expected_grid = if gw > 0 && gh > 0 {
            (gw as usize).checked_mul(gh as usize)
        } else { None };
        let expected_gw = if cell > 0 { (w - 1) / cell + 1 } else { 0 };
        let expected_gh = if cell > 0 { (h - 1) / cell + 1 } else { 0 };
        if cell <= 0 || gw != expected_gw || gh != expected_gh
            || expected_grid != Some(cm.len())
            || cm.iter().any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        {
            return mask;
        }
        let off_cells = (offset_px as f32) / (cell as f32);
        for y in 0..h {
            let fy = ((y as f32) + 0.5) / (cell as f32) - 0.5 - off_cells;
            let y1 = fy.floor() as i32;
            let wy = fy - (y1 as f32);
            let y1c = y1.clamp(0, gh - 1);
            let y2c = (y1 + 1).clamp(0, gh - 1);
            let base = (y * w) as usize;
            for x in 0..w {
                let fx = ((x as f32) + 0.5) / (cell as f32) - 0.5;
                let x1 = fx.floor() as i32;
                let wx = fx - (x1 as f32);
                let x1c = x1.clamp(0, gw - 1);
                let x2c = (x1 + 1).clamp(0, gw - 1);
                let v00 = cm[(y1c * gw + x1c) as usize];
                let v01 = cm[(y1c * gw + x2c) as usize];
                let v10 = cm[(y2c * gw + x1c) as usize];
                let v11 = cm[(y2c * gw + x2c) as usize];
                mask[base + x as usize] =
                    (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy;
            }
        }
        gaussian_blur31(&mut mask, w, h);
        return mask;
    }
    let half = (feather_px / 2.0).max(1.0);
    for x in 0..w {
        let hor = m.horizon[x as usize] + (offset_px as f32);
        let y_top = ((hor - half).floor() as i32).max(0);
        let y_bot = ((hor + half).ceil() as i32).min(h - 1);
        for y in 0..y_top {
            mask[(y * w + x) as usize] = 1.0;
        }
        for y in y_top..=y_bot {
            let mut t = (hor + half - (y as f32)) / (2.0 * half);
            t = t.clamp(0.0, 1.0);
            mask[(y * w + x) as usize] = t * t * (3.0 - 2.0 * t);
        }
    }
    mask
}

/// 剪影雕刻 (像素级蒙版修正, 原地修改 mask)。
/// R47: 像素级山脊轮廓贴合 (Sequator 风格清晰边界):
/// 不再仅靠“哪儿没星星”猜测地平线，而是直接用参考帧亮度在天光与暗山脊之间定位真实山脊线，
/// 再叠加滑块 offset_px 与柔和羽化，彻底消除银河核下方虚高波浪/圆拱与黑雾。
/// R51: 动态规划全局最优连续山脊线 (从左边界到右边界一次求全局最低代价路径)。
/// 综合: 1) 上亮下暗垂直亮度梯度 2) 局部天光/暗山体区域分离 3) 邻列平滑惩罚，
/// 彻底避免悬空树枝黑柱、山脚白灯蓝槽以及左右边缘截断。
pub fn dp_ridge_curve_from_lum(
    lum_fn: impl Fn(i32, i32) -> f32,
    w: i32,
    h: i32,
    med_h: f32,
    local_sky: &[f32],
    gnd_p25: f32,
) -> Vec<f32> {
    if w < 16 || h < 16 || local_sky.len() != w as usize {
        return vec![med_h; w.max(0) as usize];
    }
    let step_x = (w / 240).clamp(2, 6);
    let step_y = (h / 320).clamp(1, 4);
    let y_start = ((med_h - 0.14 * (h as f32)) as i32).clamp(0, h - 1);
    let y_end = ((med_h + 0.14 * (h as f32)) as i32).clamp(y_start, h - 1);

    let mut xs: Vec<i32> = (0..w).step_by(step_x as usize).collect();
    if *xs.last().unwrap_or(&0) != w - 1 {
        xs.push(w - 1);
    }
    let ys: Vec<i32> = (y_start..=y_end).step_by(step_y as usize).collect();
    let gw = xs.len();
    let gh = ys.len();
    if gw < 2 || gh < 3 {
        return vec![med_h; w as usize];
    }

    let mut sub = vec![0f32; gh * gw];
    for (r, &y) in ys.iter().enumerate() {
        for (c, &x) in xs.iter().enumerate() {
            let v = lum_fn(x, y);
            sub[r * gw + c] = if v.is_finite() { v } else { 0.0 };
        }
    }

    // 每列前缀和，快速算上下带均亮
    let band = ((0.015 * (h as f32) / (step_y as f32)).round() as usize).max(2);
    let mut csum = vec![0f32; (gh + 1) * gw];
    for r in 0..gh {
        for c in 0..gw {
            csum[(r + 1) * gw + c] = csum[r * gw + c] + sub[r * gw + c];
        }
    }

    let mut cost = vec![0f32; gh * gw];
    for r in 0..gh {
        let a0 = r.saturating_sub(band);
        let a1 = r;
        let b0 = (r + 1).min(gh);
        let b1 = (r + 1 + band).min(gh);
        let an = (a1.saturating_sub(a0)).max(1) as f32;
        let bn = (b1.saturating_sub(b0)).max(1) as f32;
        for c in 0..gw {
            let x = xs[c] as usize;
            let above = (csum[a1 * gw + c] - csum[a0 * gw + c]) / an;
            let below = (csum[b1 * gw + c] - csum[b0 * gw + c]) / bn;
            let lc = (local_sky[x] - gnd_p25).max(8.0);
            let thr = gnd_p25 + 0.30 * (local_sky[x] - gnd_p25);
            let grad_sc = ((above - below) / lc).clamp(-0.5, 1.5);
            let above_ok = ((above - thr) / lc).clamp(-1.0, 1.0);
            let below_ok = ((thr - below) / lc).clamp(-1.0, 1.0);
            let mut val = 1.5 - 1.15 * grad_sc - 0.55 * above_ok - 0.65 * below_ok;
            if r == 0 || r + 1 == gh {
                val += 0.35;
            }
            cost[r * gw + c] = val;
        }
    }

    // 前向 DP（限制单步纵跳避免边缘突变）
    let max_step = ((0.008 * (h as f32) / (step_y as f32)).round() as i32).max(2);
    let smooth_lambda = 0.22f32;
    let quad_lambda = 0.04f32;
    let mut dp = vec![0f32; gh * gw];
    let mut back = vec![0usize; gh * gw];
    for r in 0..gh {
        dp[r * gw] = cost[r * gw];
    }
    for c in 1..gw {
        for r in 0..gh {
            let lo = (r as i32 - max_step).max(0) as usize;
            let hi = (r as i32 + max_step).min((gh - 1) as i32) as usize;
            let mut best_v = f32::INFINITY;
            let mut best_p = lo;
            for pr in lo..=hi {
                let dy = (pr as f32 - r as f32).abs();
                let cand = dp[pr * gw + (c - 1)] + smooth_lambda * dy + quad_lambda * dy * dy;
                if cand < best_v {
                    best_v = cand;
                    best_p = pr;
                }
            }
            dp[r * gw + c] = cost[r * gw + c] + best_v;
            back[r * gw + c] = best_p;
        }
    }

    // 回溯最优连续路径
    let mut path_y = vec![med_h; gw];
    let mut cur = 0usize;
    let mut best_end = f32::INFINITY;
    for r in 0..gh {
        let v = dp[r * gw + (gw - 1)];
        if v < best_end {
            best_end = v;
            cur = r;
        }
    }
    path_y[gw - 1] = ys[cur] as f32;
    for c in (0..(gw - 1)).rev() {
        cur = back[cur * gw + (c + 1)];
        path_y[c] = ys[cur] as f32;
    }

    // 线性插值到全宽 w
    let mut out = vec![med_h; w as usize];
    let mut seg = 0usize;
    for x in 0..w {
        while seg + 1 < gw && xs[seg + 1] < x {
            seg += 1;
        }
        if seg + 1 >= gw {
            out[x as usize] = path_y[gw - 1];
        } else {
            let x0 = xs[seg] as f32;
            let x1 = xs[seg + 1] as f32;
            let t = if x1 > x0 { ((x as f32) - x0) / (x1 - x0) } else { 0.0 };
            out[x as usize] = path_y[seg] * (1.0 - t) + path_y[seg + 1] * t;
        }
    }
    out
}

/// R51: 快速可分离盒式均值（用于 Guided Filter，边界复制）。
pub(crate) fn box_mean_2d(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if radius == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let r = radius as i32;
    let k = (2 * radius + 1) as f32;
    let mut tmp = vec![0f32; w * h];
    for y in 0..h {
        let row = y * w;
        let mut acc = 0f32;
        for dx in -r..=r {
            let xx = dx.clamp(0, w as i32 - 1) as usize;
            acc += src[row + xx];
        }
        tmp[row] = acc / k;
        for x in 1..w {
            let x_rem = (x as i32 - r - 1).clamp(0, w as i32 - 1) as usize;
            let x_add = (x as i32 + r).clamp(0, w as i32 - 1) as usize;
            acc += src[row + x_add] - src[row + x_rem];
            tmp[row + x] = acc / k;
        }
    }
    let mut out = vec![0f32; w * h];
    for x in 0..w {
        let mut acc = 0f32;
        for dy in -r..=r {
            let yy = dy.clamp(0, h as i32 - 1) as usize;
            acc += tmp[yy * w + x];
        }
        out[x] = acc / k;
        for y in 1..h {
            let y_rem = (y as i32 - r - 1).clamp(0, h as i32 - 1) as usize;
            let y_add = (y as i32 + r).clamp(0, h as i32 - 1) as usize;
            acc += tmp[y_add * w + x] - tmp[y_rem * w + x];
            out[y * w + x] = acc / k;
        }
    }
    out
}

/// R51: Guided Filter 边缘吸附滤波，使蒙版边缘精准紧贴原图山脊与细树枝。
pub fn guided_filter_mask(mask: &mut [f32], guide_px: &[i32], w: i32, h: i32, radius: i32, eps: f32) {
    if !guided_filter_enabled() || w <= 0 || h <= 0 || radius <= 0 {
        return;
    }
    let n = match checked_mask_pixels(w, h) {
        Some(v) if mask.len() == v && guide_px.len() == v => v,
        _ => return,
    };
    let (wu, hu, ru) = (w as usize, h as usize, radius.clamp(1, 16) as usize);
    let mut g = vec![0f32; n];
    let mut gg = vec![0f32; n];
    let mut gm = vec![0f32; n];
    for i in 0..n {
        let gv = (lum_of(guide_px[i]) / 255.0).clamp(0.0, 1.0);
        let mv = if mask[i].is_finite() { mask[i].clamp(0.0, 1.0) } else { 0.0 };
        g[i] = gv;
        gg[i] = gv * gv;
        gm[i] = gv * mv;
    }
    let mean_g = box_mean_2d(&g, wu, hu, ru);
    let mean_m = box_mean_2d(mask, wu, hu, ru);
    let mean_gg = box_mean_2d(&gg, wu, hu, ru);
    let mean_gm = box_mean_2d(&gm, wu, hu, ru);
    let e = eps.max(1e-5);
    let mut a = vec![0f32; n];
    let mut b = vec![0f32; n];
    for i in 0..n {
        let var_g = (mean_gg[i] - mean_g[i] * mean_g[i]).max(0.0);
        let cov_gm = mean_gm[i] - mean_g[i] * mean_m[i];
        let ai = cov_gm / (var_g + e);
        a[i] = ai;
        b[i] = mean_m[i] - ai * mean_g[i];
    }
    let mean_a = box_mean_2d(&a, wu, hu, ru);
    let mean_b = box_mean_2d(&b, wu, hu, ru);
    for i in 0..n {
        mask[i] = (mean_a[i] * g[i] + mean_b[i]).clamp(0.0, 1.0);
    }
}

/// R51 (Step 2 语义接口): 读取可选的端侧 AI 天空概率图 (float32 LE [sw * sh], 0..=1)。
pub fn load_semantic_prior(path: &str, sw: i32, sh: i32) -> Result<Vec<f32>, String> {
    if sw <= 0 || sh <= 0 || sw > 8192 || sh > 8192 {
        return Err("语义蒙版尺寸无效".into());
    }
    let expected = (sw as usize).checked_mul(sh as usize).ok_or("语义蒙版尺寸溢出")?;
    let bytes = std::fs::read(path).map_err(|e| format!("读取语义蒙版失败: {}", e))?;
    if bytes.len() != expected * 4 {
        return Err("语义蒙版字节长度与尺寸不匹配".into());
    }
    let mut out = Vec::with_capacity(expected);
    for chunk in bytes.chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        out.push(if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 });
    }
    Ok(out)
}

/// R51 (Step 2 语义融合): 将端侧语义概率图双线性上采样并与现有 DP/运动先验融合。
pub fn fuse_semantic_prior(
    mask: &mut [f32],
    sem: &[f32],
    sw: i32,
    sh: i32,
    w: i32,
    h: i32,
    weight: f32,
) {
    if sw <= 0 || sh <= 0 || w <= 0 || h <= 0 || !weight.is_finite() {
        return;
    }
    let alpha = weight.clamp(0.0, 1.0);
    if alpha <= 0.0 || sem.len() != (sw as usize) * (sh as usize) || mask.len() != (w as usize) * (h as usize) {
        return;
    }
    for y in 0..h {
        let fy = if h > 1 { (y as f32) * ((sh - 1) as f32) / ((h - 1) as f32) } else { 0.0 };
        let y0 = (fy.floor() as i32).clamp(0, sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (fy - y0 as f32).clamp(0.0, 1.0);
        let row = (y * w) as usize;
        for x in 0..w {
            let fx = if w > 1 { (x as f32) * ((sw - 1) as f32) / ((w - 1) as f32) } else { 0.0 };
            let x0 = (fx.floor() as i32).clamp(0, sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let wx = (fx - x0 as f32).clamp(0.0, 1.0);
            let v00 = sem[(y0 * sw + x0) as usize];
            let v01 = sem[(y0 * sw + x1) as usize];
            let v10 = sem[(y1 * sw + x0) as usize];
            let v11 = sem[(y1 * sw + x1) as usize];
            let sv_raw = (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy;
            // v68.22: U2NetP 在暗地面有残余概率尾巴 (镇安底部 p90≈0.39),
            // 线性融合时权重 0.1–0.55 都会把地面蒙版抬过下游阈值,
            // 成片地面抬亮更雾且调权重无效 (实测饱和)。先对先验做
            // smoothstep 锐化压掉残余尾巴, 再按权重融合。
            let t = ((sv_raw - 0.55) / 0.30).clamp(0.0, 1.0);
            let sv = t * t * (3.0 - 2.0 * t);
            let idx = row + x as usize;
            // v68.22: 只在蒙版过渡带融合 (gate 在 mask=0/1 内部为 0):
            // 地面/天空内部不被先验抬升, 镇安实测底部抬亮与竖条纹
            // 均来自内部区域被先验改动; AI 只修山脊边界位置。
            let m0 = mask[idx];
            let gate = (m0 / 0.2).clamp(0.0, 1.0) * ((1.0 - m0) / 0.2).clamp(0.0, 1.0);
            mask[idx] = (m0 + alpha * gate * (sv - m0)).clamp(0.0, 1.0);
        }
    }
}


/// smoothstep01: t 钳到 [0,1] 后 3t²-2t³。
#[inline]
pub fn smoothstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// v68.28: semantic 权重 -> 全域约束强度。旧 gate 融合里 0.35 只是过渡带
/// 内的混合系数 (带外恒零作用); v2 把 0.35 重新标定为"全强度约束"
/// (审计 §2.6: 强度 1 时冠区 fg 19%->63%、全图过渡像素 40%->2% 量级,
/// 强度 0.77 时 cap/floor 落在 0.25/0.75 过渡带反而更宽)。weight<0.35
/// 线性减弱约束, >0.35 封顶。SF_SEM_STRENGTH 直接覆盖强度扫参。
pub fn semantic_strength(weight: f32) -> f32 {
    if let Ok(v) = std::env::var("SF_SEM_STRENGTH") {
        if let Ok(f) = v.parse::<f32>() {
            if f.is_finite() {
                return f.clamp(0.0, 1.0);
            }
        }
    }
    if !weight.is_finite() {
        return 0.0;
    }
    (weight / SEMANTIC_WEIGHT_DEFAULT).clamp(0.0, 1.0)
}

/// semantic 概率图双线性上采样到全分坐标 (x,y) (与旧融合逐式一致)。
#[inline]
pub fn semantic_sample(sem: &[f32], sw: i32, sh: i32, w: i32, h: i32, x: i32, y: i32) -> f32 {
    let fy = if h > 1 { (y as f32) * ((sh - 1) as f32) / ((h - 1) as f32) } else { 0.0 };
    let fx = if w > 1 { (x as f32) * ((sw - 1) as f32) / ((w - 1) as f32) } else { 0.0 };
    let y0 = (fy.floor() as i32).clamp(0, sh - 1);
    let x0 = (fx.floor() as i32).clamp(0, sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let x1 = (x0 + 1).min(sw - 1);
    let wy = (fy - y0 as f32).clamp(0.0, 1.0);
    let wx = (fx - x0 as f32).clamp(0.0, 1.0);
    let v00 = sem[(y0 * sw + x0) as usize];
    let v01 = sem[(y0 * sw + x1) as usize];
    let v10 = sem[(y1 * sw + x0) as usize];
    let v11 = sem[(y1 * sw + x1) as usize];
    (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy
}

/// v68.28: 估计 guide (参考帧 gamma8) 在 semantic 高置信天空区的亮度中位,
/// 作亮度否决的参照标尺。采样步长自适应 (约 4096 点), sv>0.9 才计入;
/// 样本不足返回 None (否决关闭)。
pub fn semantic_guide_sky_med(
    sem: &[f32],
    sw: i32,
    sh: i32,
    w: i32,
    h: i32,
    guide_at: impl Fn(i32, i32) -> f32,
) -> Option<f32> {
    if sw <= 0 || sh <= 0 || w <= 0 || h <= 0 || sem.len() != (sw as usize) * (sh as usize) {
        return None;
    }
    let step = (((w as i64 * h as i64) / 16384).max(1) as f64).sqrt().ceil() as i32;
    let mut vals: Vec<f32> = Vec::with_capacity(4096);
    let mut y = step / 2;
    while y < h {
        let mut x = step / 2;
        while x < w {
            if semantic_sample(sem, sw, sh, w, h, x, y) > 0.9 {
                let v = guide_at(x, y);
                if v.is_finite() {
                    vals.push(v);
                }
            }
            x += step;
        }
        y += step;
    }
    if vals.len() < 64 {
        return None;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let med = vals[vals.len() / 2];
    if med > 4.0 { Some(med) } else { None }
}

/// v68.28: semantic 全域置信约束 (单像素)。去掉旧 gate (只在 DP 脊线
/// ±5px 过渡带内有效, 树冠/细枝数学上零作用), 改为:
/// - 高置信地面 (sv<=0.10 全强度, 0.30 处归零): mask 上限钳到
///   1-0.99*strength*conf —— 树冠/建筑/山脊悬空前景真判地面;
/// - 高置信天空 (sv>=0.90 全强度, 0.70 处归零): mask 下限抬到
///   0.99*strength*conf —— motion 灰雾区 (镇安右下 mk≈0.37) 拉回天空;
/// - 中间概率区 (0.30..0.70) 不约束, 交 DP/motion/guided。
/// 两道否决防 semantic 误判侵入:
/// - 亮度否决: 地面 cap 只压暗像素 (lum<=0.70*sky_med 全压,
///   >=1.05*sky_med 不压: 银河/亮星/天空透空不被误判地面切掉;
///   代价是亮雪山/亮建筑地面 cap 失效, 靠 DP/motion 兜底);
///   天空 floor 只抬非极暗像素 (lum<=0.25*sky_med 不抬,
///   >=0.60*sky_med 全抬: semantic 粗格漏掉的暗细枝不被强制天空拖糊)。
/// - motion 反证否决: motion 高置信反向证据按 conf 比例削弱约束。
/// lum/sky_med 任一缺失 (None) 时亮度否决关闭; motion 缺失时反证关闭。
#[inline]
pub fn semantic_clamp_pixel(
    m0: f32,
    sv_raw: f32,
    strength: f32,
    lum: Option<f32>,
    sky_med: Option<f32>,
    motion: Option<(f32, f32)>,
) -> f32 {
    let m = if m0.is_finite() { m0.clamp(0.0, 1.0) } else { 0.0 };
    if strength <= 0.0 || !sv_raw.is_finite() {
        return m;
    }
    let sv = sv_raw.clamp(0.0, 1.0);
    let gnd_conf = smoothstep01((0.30 - sv) / 0.20);
    let sky_conf = smoothstep01((sv - 0.70) / 0.20);
    if gnd_conf <= 0.0 && sky_conf <= 0.0 {
        return m;
    }
    let (mscore, mconf) = motion.unwrap_or((0.0, 0.0));
    let mconf = mconf.clamp(0.0, 1.0);
    let mut out = m;
    if gnd_conf > 0.0 {
        let mut k = strength * gnd_conf;
        if let (Some(l), Some(sm)) = (lum, sky_med) {
            if sm > 0.0 {
                k *= smoothstep01((1.05 * sm - l) / (0.35 * sm));
            }
        }
        // motion 强判天空 -> 反证削弱地面 cap
        k *= 1.0 - mconf * smoothstep01((mscore - 0.25) / 0.40);
        if k > 0.0 {
            out = out.min(1.0 - 0.99 * k);
        }
    }
    if sky_conf > 0.0 {
        let mut k = strength * sky_conf;
        if let (Some(l), Some(sm)) = (lum, sky_med) {
            if sm > 0.0 {
                k *= smoothstep01((l - 0.25 * sm) / (0.35 * sm));
            }
        }
        // motion 强判地面 -> 反证削弱天空 floor
        k *= 1.0 - mconf * smoothstep01((-mscore - 0.25) / 0.40);
        if k > 0.0 {
            out = out.max(0.99 * k);
        }
    }
    out.clamp(0.0, 1.0)
}

/// v68.28: semantic 全域约束融合 (整图版, 预览通路; 堆栈通路走
/// linear::masks 的带式版, 同一 semantic_clamp_pixel 逐像素口径)。
/// guide 为参考帧 argb (亮度否决用), motion 预览无多帧证据传 None。
/// 本函数幂等 (纯 min/max 钳制): guided 后再调一次即 re-clamp,
/// 防 guided 把银河纹理印进蒙版越过 semantic 约束界。
pub fn fuse_semantic_prior_v2(
    mask: &mut [f32],
    sem: &[f32],
    sw: i32,
    sh: i32,
    w: i32,
    h: i32,
    weight: f32,
    guide_px: Option<&[i32]>,
    motion: Option<&MotionEvidence>,
) {
    if sw <= 0 || sh <= 0 || w <= 0 || h <= 0 {
        return;
    }
    let strength = semantic_strength(weight);
    if strength <= 0.0
        || sem.len() != (sw as usize) * (sh as usize)
        || mask.len() != (w as usize) * (h as usize)
    {
        return;
    }
    let guide = guide_px.filter(|g| g.len() == mask.len());
    let sky_med = guide.and_then(|g| {
        semantic_guide_sky_med(sem, sw, sh, w, h, |x, y| lum_of(g[(y * w + x) as usize]))
    });
    for y in 0..h {
        let row = (y * w) as usize;
        for x in 0..w {
            let idx = row + x as usize;
            let sv = semantic_sample(sem, sw, sh, w, h, x, y);
            let lum = guide.map(|g| lum_of(g[idx]));
            let mo = motion.map(|e| e.sample(x, y));
            mask[idx] = semantic_clamp_pixel(mask[idx], sv, strength, lum, sky_med, mo);
        }
    }
}

fn snap_ridge_horizon(mask: &mut [f32], base_px: &[i32], m: &Model, offset_px: i32, feather_px: f32) {
    let (w, h) = (m.w, m.h);
    let mut h_sorted = m.horizon.clone();
    h_sorted.sort_by(|a, b| a.total_cmp(b));
    let med_h = h_sorted[(w / 2) as usize];

    // R50 (Part B): 逐列局部天光基准 + 边缘连续性约束。
    // 1) 上方天光按列取中位数并做宽窗平滑，再用 global_sky_med * 1.15 封顶（防止银河亮核抬高阈值），
    //    解决左侧暗余晖区域用全局阈值偏高的问题；
    // 2) 下方地景仍用全局暗部 P25（避开山脚白灯）；
    // 3) 逐列向上寻找第一段实心暗山体后，用全宽山脊中位与邻列连续性压平边缘暗树丛跳变。
    let sky_y0 = ((med_h - 0.25 * (h as f32)) as i32).clamp(0, h - 1);
    let sky_y1 = ((med_h - 0.10 * (h as f32)) as i32).clamp(sky_y0, h - 1);
    let gnd_y0 = ((med_h + 0.08 * (h as f32)) as i32).clamp(0, h - 1);
    let gnd_y1 = ((med_h + 0.28 * (h as f32)) as i32).clamp(gnd_y0, h - 1);

    let step_x = (w / 128).max(1);
    let step_y = (h / 160).max(1);
    let mut gnd_vals = Vec::with_capacity(2048);
    let mut y = gnd_y0;
    while y <= gnd_y1 {
        let row = (y * w) as usize;
        let mut x = 0i32;
        while x < w {
            gnd_vals.push(lum_of(base_px[row + x as usize]));
            x += step_x;
        }
        y += step_y;
    }
    let mut col_sky = vec![0f32; w as usize];
    let mut col_tmp = Vec::with_capacity(64);
    for x in 0..w {
        col_tmp.clear();
        let mut yy = sky_y0;
        while yy <= sky_y1 {
            col_tmp.push(lum_of(base_px[(yy * w + x) as usize]));
            yy += step_y;
        }
        if col_tmp.is_empty() {
            col_sky[x as usize] = 0.0;
        } else {
            col_tmp.sort_by(|a, b| a.total_cmp(b));
            col_sky[x as usize] = col_tmp[col_tmp.len() / 2];
        }
    }
    if gnd_vals.is_empty() {
        return;
    }
    let mut sky_sorted = col_sky.clone();
    sky_sorted.sort_by(|a, b| a.total_cmp(b));
    let sky_med = sky_sorted[(w / 2) as usize];
    gnd_vals.sort_by(|a, b| a.total_cmp(b));
    let gnd_p25 = gnd_vals[gnd_vals.len() / 4];
    if sky_med - gnd_p25 < 8.0 {
        return;
    }
    let sky_hw = (w / 18).max(12);
    let mut local_sky = moving_avg(&col_sky, sky_hw);
    let sky_cap = sky_med * 1.15;
    let sky_flr = gnd_p25 + (sky_med - gnd_p25) * 0.45;
    for v in &mut local_sky {
        *v = v.clamp(sky_flr, sky_cap);
    }

    let ridge = if dp_horizon_enabled() {
        dp_ridge_curve_from_lum(
            |x, yy| lum_of(base_px[(yy * w + x) as usize]),
            w,
            h,
            med_h,
            &local_sky,
            gnd_p25,
        )
    } else {
        let y_start = ((med_h - 0.14 * (h as f32)) as i32).clamp(0, h - 1);
        let y_end = ((med_h + 0.32 * (h as f32)) as i32).clamp(y_start, h - 1);
        let solid_win = ((0.018 * (h as f32)).round() as i32).max(24);
        let mut r = vec![y_end as f32; w as usize];
        for x in 0..w {
            let thr = gnd_p25 + 0.28 * (local_sky[x as usize] - gnd_p25);
            let mut dark_run = 0i32;
            let mut found = y_end as f32;
            for yy in y_start..=y_end {
                let l = lum_of(base_px[(yy * w + x) as usize]);
                if l < thr {
                    dark_run += 1;
                    if dark_run >= solid_win {
                        found = (yy - solid_win + 1) as f32;
                        break;
                    }
                } else {
                    dark_run = 0;
                }
            }
            r[x as usize] = found;
        }
        let mut r_mid = r.clone();
        r_mid.sort_by(|a, b| a.total_cmp(b));
        let ridge_med = r_mid[(w / 2) as usize];
        let edge_tol_up = 0.055 * (h as f32);
        for v in &mut r {
            if *v < ridge_med - edge_tol_up {
                *v = ridge_med - edge_tol_up;
            }
        }
        let r = median_filter(&r, 4);
        moving_avg(&r, 3)
    };

    // 直接用贴合后的山脊线 + 滑块偏移重新光栅化柔和羽化蒙版
    let half = (feather_px / 2.0).max(1.0);
    let off = offset_px as f32;
    for x in 0..w {
        let hor = ridge[x as usize] + off;
        let y_top = ((hor - half).floor() as i32).max(0);
        let y_bot = ((hor + half).ceil() as i32).min(h - 1);
        for yy in 0..y_top {
            mask[(yy * w + x) as usize] = 1.0;
        }
        for yy in y_top..=y_bot {
            let mut t = (hor + half - (yy as f32)) / (2.0 * half);
            t = t.clamp(0.0, 1.0);
            mask[(yy * w + x) as usize] = t * t * (3.0 - 2.0 * t);
        }
        for yy in (y_bot + 1)..h {
            mask[(yy * w + x) as usize] = 0.0;
        }
    }
    // v68.28: v2 口径 guided 只在融合最后跑一次 (job_mask_render 统一收尾,
    // 与堆栈同序同参); 旧口径 snap 内先跑一次 (预览双重 guided)。
    if !mask_v2_enabled() {
        guided_filter_mask(mask, base_px, w, h, 6, 0.008);
    }
}

pub fn carve_silhouettes(mask: &mut [f32], base_px: &[i32], m: &Model, offset_px: i32, feather_px: f32) {
    if m.all_sky {
        return;
    }
    let (w, h) = (m.w, m.h);
    match checked_mask_pixels(w, h) {
        Some(v) if mask.len() == v && base_px.len() == v && m.horizon.len() == w as usize
            && m.horizon.iter().all(|x| x.is_finite()) => {}
        _ => return,
    }
    if !legacy_cell_mask_enabled() {
        snap_ridge_horizon(mask, base_px, m, offset_px, feather_px);
        return;
    }
    let off = offset_px as f32;
    let mut sky_lvl = vec![0f32; w as usize];
    let mut slope = vec![0f32; w as usize];
    let mut col = [0f32; 512];
    for x in 0..w {
        let mut y1 = (m.horizon[x as usize] + off - 260.0) as i32;
        let mut y2 = (m.horizon[x as usize] + off - 140.0) as i32;
        y1 = y1.max(0);
        y2 = y2.min(h - 1).max(y1);
        let mut n = 0usize;
        let mut y = y1;
        while y <= y2 && n < col.len() {
            col[n] = lum_of(base_px[(y * w + x) as usize]);
            n += 1;
            y += 2;
        }
        if n == 0 {
            sky_lvl[x as usize] = 255.0;
            continue;
        }
        let mut tmp = col[..n].to_vec();
        tmp.sort_by(|a, b| a.total_cmp(b));
        sky_lvl[x as usize] = tmp[n / 2];
        if n >= 16 {
            let half = n / 2;
            let mut up = col[..half].to_vec();
            let mut lo = col[half..n].to_vec();
            up.sort_by(|a, b| a.total_cmp(b));
            lo.sort_by(|a, b| a.total_cmp(b));
            slope[x as usize] = (lo[lo.len() / 2] - up[up.len() / 2]) / (n as f32);
        }
    }
    let mut sm = vec![0f32; w as usize];
    for x in 0..w {
        let mut nb = [0f32; 17];
        let mut n = 0usize;
        for k in -8..=8 {
            let xx = (x + k).clamp(0, w - 1);
            nb[n] = sky_lvl[xx as usize];
            n += 1;
        }
        nb.sort_by(|a, b| a.total_cmp(b));
        sm[x as usize] = nb[n / 2];
    }
    // R43: 用全宽中位天光限制局部采样上限，防止银河核心/亮带列把雕刻阈值拉高而在山脊上方雕出竖直黑柱。
    let mut g_sorted = sm.clone();
    g_sorted.sort_by(|a, b| a.total_cmp(b));
    let g_cap = if !g_sorted.is_empty() { g_sorted[g_sorted.len() / 2] * 1.12 } else { 255.0 };
    for v in &mut sm {
        if *v > g_cap { *v = g_cap; }
    }
    // 梯度外推 (仅假星门控场景): 核下天空亮度向山脊陡降
    // (镇安实测采样带 70 -> 山脊上 46), 固定阈值把正常天空
    // 当剪影雕掉成冻结三角。按采样带上下半中位差估斜率,
    // 阈值随 y 外推; 斜率缓 (<0.03/px) 或未门控时不变。
    let mut slope_sm = vec![0f32; w as usize];
    if m.boundary_fill && triangle_fix_enabled() {
        for x in 0..w {
            let mut nb = [0f32; 17];
            let mut n = 0usize;
            for k in -8..=8 {
                let xx = (x + k).clamp(0, w - 1);
                nb[n] = slope[xx as usize];
                n += 1;
            }
            nb.sort_by(|a, b| a.total_cmp(b));
            let v = nb[n / 2];
            slope_sm[x as usize] = if v < -0.03 { v.max(-0.12) } else { 0.0 };
        }
    }
    // R43: 收紧雕刻带高度 (220 -> 96), 避免低亮度夜空和左/右两侧微弱暗晕被误雕成大块黑雾。
    let band_up = 96;
    for x in 0..w {
        // R40: 与 linear/masks.rs 保持一致，改用自适应落差阈值避免预览/非带式路径在银河下方雕出黑雾。
        let thr = sm[x as usize] - 10.0f32.max(sm[x as usize] * 0.42);
        let y_top = ((m.horizon[x as usize] + off - (band_up as f32)) as i32).max(0);
        let y_bot = ((m.horizon[x as usize] + off + feather_px + 8.0) as i32).min(h - 1);
        for y in y_top..=y_bot {
            let j = (y * w + x) as usize;
            if mask[j] <= 0.001 {
                continue;
            }
            let lum = lum_of(base_px[j]);
            let thr_y = (thr + slope_sm[x as usize]
                * ((y as f32) - (m.horizon[x as usize] + off - 200.0)).max(0.0))
                .max(thr - triangle_carve_drop());
            let mut f = (lum - (thr_y - 6.0)) / 12.0;
            f = f.clamp(0.0, 1.0);
            if f < 1.0 {
                mask[j] *= f * f * (3.0 - 2.0 * f);
            }
        }
    }
    // R43: 对雕刻带附近做轻量水平均值平滑 (半宽 4px), 彻底消除逐列独立雕刻产生的垂直硬边/黑柱接缝。
    let mut min_y = h;
    let mut max_y = 0i32;
    for x in 0..w {
        let yt = ((m.horizon[x as usize] + off - (band_up as f32)) as i32).max(0);
        let yb = ((m.horizon[x as usize] + off + feather_px + 8.0) as i32).min(h - 1);
        if yt < min_y { min_y = yt; }
        if yb > max_y { max_y = yb; }
    }
    if min_y <= max_y {
        let mut row_tmp = vec![0f32; w as usize];
        for y in min_y..=max_y {
            let base = (y * w) as usize;
            for x in 0..w {
                let mut acc = 0.0f32;
                let mut cnt = 0.0f32;
                for k in -4..=4 {
                    let xx = (x + k).clamp(0, w - 1) as usize;
                    acc += mask[base + xx];
                    cnt += 1.0;
                }
                row_tmp[x as usize] = acc / cnt;
            }
            mask[base..base + w as usize].copy_from_slice(&row_tmp);
        }
    }
}

fn lum_of(p: i32) -> f32 {
    0.299 * (((p >> 16) & 0xFF) as f32) + 0.587 * (((p >> 8) & 0xFF) as f32) + 0.114 * ((p & 0xFF) as f32)
}

pub fn default_feather(w: i32) -> f32 {
    4.0f32.max((w as f32) / 256.0) // v68.24: 预览羽化与堆栈 0.25% 口径一致 (旧 max(24,w/42))
}

/// 逐帧星点存在门控图 (整图版)。
pub fn gate_from_stars(stars: &[Star], w: i32, h: i32) -> Vec<f32> {
    let gg = gate_grid_from_stars(stars, w, h);
    resize_bilinear(&gg.g, gg.gw, gg.gh, w, h)
}

#[derive(Clone)]
pub struct GateGrid {
    pub g: Vec<f32>,
    pub gw: i32,
    pub gh: i32,
}

pub fn gate_grid_from_stars(stars: &[Star], w: i32, h: i32) -> GateGrid {
    if checked_mask_pixels(w, h).is_none() {
        return GateGrid { g: Vec::new(), gw: 0, gh: 0 };
    }
    let cell = 32;
    let gw = (w + cell - 1) / cell;
    let gh = (h + cell - 1) / cell;
    let mut g = vec![0f32; (gw * gh) as usize];
    for s in stars {
        if !s.x.is_finite() || !s.y.is_finite() || s.x < 0.0 || s.y < 0.0
            || s.x >= w as f32 || s.y >= h as f32
        {
            continue;
        }
        let cx = (((s.x / (cell as f32)) as i32).clamp(0, gw - 1)) as usize;
        let cy = (((s.y / (cell as f32)) as i32).clamp(0, gh - 1)) as usize;
        g[cy * (gw as usize) + cx] = 1.0;
    }
    // 膨胀半径随星点稀疏度自适应: 星少时固定 2 格门控覆盖斑驳,
    // 累积权重在天空中成块变化, 背景出现圆角矩形斑
    // (2026-12-14 真实地景序列复现, 关 mw/purity/梯度均不消失)。
    // 星密时保持原 2 格不变。
    let spacing = ((gw * gh) as f32 / stars.len().max(1) as f32).sqrt();
    let dilate_k = ((spacing * 0.75).ceil() as i32).clamp(2, 12);
    for _ in 0..dilate_k {
        g = dilate(&g, gw, gh);
    }
    g = blur3f(&g, gw, gh);
    g = blur3f(&g, gw, gh);
    GateGrid { g, gw, gh }
}

/// 按 resizeBilinear 同一映射求值行带 [y0,y1) 的门控。
pub fn gate_band_from_grid(gg: &GateGrid, w: i32, h: i32, y0: i32, y1: i32, out: &mut [f32]) {
    let (sw, sh) = (gg.gw, gg.gh);
    if w <= 0 || h <= 0 || sw <= 0 || sh <= 0 || y0 < 0 || y1 < y0 || y1 > h
        || gg.g.len() != (sw as usize).saturating_mul(sh as usize)
        || out.len() != (w as usize).saturating_mul((y1 - y0) as usize)
    {
        return;
    }
    let x_ratio = (sw as f32) / (w as f32);
    let y_ratio = (sh as f32) / (h as f32);
    for y in y0..y1 {
        let fy = ((y as f32) + 0.5) * y_ratio - 0.5;
        let y1i = fy.floor() as i32;
        let wy = fy - (y1i as f32);
        let y1c = y1i.clamp(0, sh - 1);
        let y2c = (y1i + 1).clamp(0, sh - 1);
        let base = ((y - y0) * w) as usize;
        for x in 0..w {
            let fx = ((x as f32) + 0.5) * x_ratio - 0.5;
            let x1 = fx.floor() as i32;
            let wx = fx - (x1 as f32);
            let x1c = x1.clamp(0, sw - 1);
            let x2c = (x1 + 1).clamp(0, sw - 1);
            let v00 = gg.g[(y1c * sw + x1c) as usize];
            let v01 = gg.g[(y1c * sw + x2c) as usize];
            let v10 = gg.g[(y2c * sw + x1c) as usize];
            let v11 = gg.g[(y2c * sw + x2c) as usize];
            out[base + x as usize] =
                (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy;
        }
    }
}

fn dilate_b(g: &[bool], gw: i32, gh: i32) -> Vec<bool> {
    let mut out = vec![false; g.len()];
    for y in 0..gh {
        for x in 0..gw {
            let mut v = false;
            'outer: for dy in -1..=1 {
                let yy = y + dy;
                if yy < 0 || yy >= gh {
                    continue;
                }
                for dx in -1..=1 {
                    let xx = x + dx;
                    if xx < 0 || xx >= gw {
                        continue;
                    }
                    if g[(yy * gw + xx) as usize] {
                        v = true;
                        break 'outer;
                    }
                }
            }
            out[(y * gw + x) as usize] = v;
        }
    }
    out
}

fn dilate(g: &[f32], gw: i32, gh: i32) -> Vec<f32> {
    let mut out = vec![0f32; g.len()];
    for y in 0..gh {
        for x in 0..gw {
            let mut mx = 0f32;
            for dy in -1..=1 {
                let yy = y + dy;
                if yy < 0 || yy >= gh {
                    continue;
                }
                for dx in -1..=1 {
                    let xx = x + dx;
                    if xx < 0 || xx >= gw {
                        continue;
                    }
                    mx = mx.max(g[(yy * gw + xx) as usize]);
                }
            }
            out[(y * gw + x) as usize] = mx;
        }
    }
    out
}

fn blur3f(g: &[f32], gw: i32, gh: i32) -> Vec<f32> {
    let mut out = vec![0f32; g.len()];
    for y in 0..gh {
        for x in 0..gw {
            let mut s = 0f64;
            let mut n = 0;
            for dy in -1..=1 {
                let yy = y + dy;
                if yy < 0 || yy >= gh {
                    continue;
                }
                for dx in -1..=1 {
                    let xx = x + dx;
                    if xx < 0 || xx >= gw {
                        continue;
                    }
                    s += g[(yy * gw + xx) as usize] as f64;
                    n += 1;
                }
            }
            out[(y * gw + x) as usize] = (s / (n as f64)) as f32;
        }
    }
    out
}

fn fill_nan(a: &mut [f32]) {
    let mut last = f32::NAN;
    for i in 0..a.len() {
        if a[i].is_nan() {
            if !last.is_nan() {
                a[i] = last;
            }
        } else {
            last = a[i];
        }
    }
    let mut last = f32::NAN;
    for i in (0..a.len()).rev() {
        if a[i].is_nan() {
            if !last.is_nan() {
                a[i] = last;
            }
        } else {
            last = a[i];
        }
    }
}

fn median_filter(a: &[f32], half_win: i32) -> Vec<f32> {
    let mut out = vec![0f32; a.len()];
    let mut win = vec![0f32; (2 * half_win + 1) as usize];
    for i in 0..a.len() {
        let mut m = 0usize;
        for k in -half_win..=half_win {
            let j = (i as i32 + k).clamp(0, (a.len() - 1) as i32);
            win[m] = a[j as usize];
            m += 1;
        }
        let mut sorted = win[..m].to_vec();
        sorted.sort_by(|x, y| x.total_cmp(y));
        out[i] = sorted[m / 2];
    }
    out
}

fn moving_avg(a: &[f32], half_win: i32) -> Vec<f32> {
    let mut out = vec![0f32; a.len()];
    for i in 0..a.len() {
        let mut s = 0f64;
        let mut n = 0;
        for k in -half_win..=half_win {
            let j = (i as i32 + k).clamp(0, (a.len() - 1) as i32);
            s += a[j as usize] as f64;
            n += 1;
        }
        out[i] = (s / (n as f64)) as f32;
    }
    out
}

fn clamp_i(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// 模型地平线与真值逐列偏差统计 (中位/90 分位/最大)。
pub fn horizon_error(m: &Model, truth_horizon: &[f32]) -> [f64; 3] {
    let mut a: Vec<f64> = (0..m.w)
        .map(|x| (m.horizon[x as usize] - truth_horizon[x as usize]).abs() as f64)
        .collect();
    a.sort_by(|x, y| x.total_cmp(y));
    [a[a.len() / 2], a[(0.9 * (a.len() as f64)) as usize], a[a.len() - 1]]
}

pub fn _unused(_: i32) {
    let _ = clamp_i(0, 0, 1);
}


#[cfg(test)]
mod mask_coverage_tests {
    use super::{coverage, rasterize, MaskCoverage, Model};

    #[test]
    fn coverage_classifies_sky_ground_and_feather_pixels() {
        let stats = coverage(&[1.0, 0.99, 0.0, 0.02, 0.5, 0.94, 0.06]);
        assert_eq!(stats.sky_pixels, 2);
        assert_eq!(stats.ground_pixels, 2);
        assert_eq!(stats.transition_pixels, 3);
        assert_eq!(stats.invalid_pixels, 0);
        assert_eq!(stats.total(), 7);
        assert!(stats.summary().contains("天空"));
    }

    #[test]
    fn coverage_counts_non_finite_values_separately() {
        let stats = coverage(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0, 0.0]);
        assert_eq!(stats.invalid_pixels, 3);
        assert_eq!(stats.sky_pixels, 1);
        assert_eq!(stats.ground_pixels, 1);
    }

    #[test]
    fn all_sky_raster_has_full_sky_coverage() {
        let model = Model {
            horizon: vec![8.0; 4], all_sky: true, w: 4, h: 8,
            median_horizon: 8.0, cell_mask: None, cell: 0, gw: 0, gh: 0, boundary_fill: false,
        };
        let mask = rasterize(&model, 0, 2.0);
        assert_eq!(mask.len(), 32);
        assert!(mask.iter().all(|&v| v == 1.0));
        let stats: MaskCoverage = coverage(&mask);
        assert_eq!(stats.sky_pixels, 32);
        assert_eq!(stats.ground_pixels, 0);
    }

    #[test]
    fn horizon_raster_is_finite_and_bounded() {
        let model = Model {
            horizon: vec![4.0; 4], all_sky: false, w: 4, h: 8,
            median_horizon: 4.0, cell_mask: None, cell: 0, gw: 0, gh: 0, boundary_fill: false,
        };
        let mask = rasterize(&model, 1, 4.0);
        assert_eq!(mask.len(), 32);
        assert!(mask.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let stats = coverage(&mask);
        assert_eq!(stats.invalid_pixels, 0);
        assert!(stats.sky_pixels > 0);
        assert!(stats.ground_pixels > 0);
    }
}


#[cfg(test)]
mod v57_mask_input_safety_tests {
    use super::{estimate, gate_band_from_grid, gate_grid_from_stars, rasterize};
    use crate::detector::Star;

    fn star(x: f32, y: f32) -> Star {
        Star { x, y, value: 1.0, peak: 1.0, area: 1 }
    }

    #[test]
    fn invalid_dimensions_do_not_allocate_or_panic() {
        let model = estimate(&[], -10, 0);
        assert_eq!(model.w, 0);
        assert!(rasterize(&model, 0, 10.0).is_empty());
        let grid = gate_grid_from_stars(&[], 0, 100);
        assert!(grid.g.is_empty());
        assert_eq!((grid.gw, grid.gh), (0, 0));
    }

    #[test]
    fn non_finite_and_out_of_frame_stars_are_ignored() {
        let stars = [
            star(10.0, 10.0),
            star(f32::NAN, 20.0),
            star(20.0, f32::INFINITY),
            star(-1.0, 30.0),
            star(400.0, 20.0),
        ];
        let model = estimate(&stars, 320, 240);
        assert_eq!(model.horizon.len(), 320);
        assert!(model.horizon.iter().all(|v| v.is_finite()));
        let grid = gate_grid_from_stars(&stars, 320, 240);
        assert!(grid.g.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
    }

    #[test]
    fn gate_band_rejects_wrong_output_length_without_writing() {
        let grid = gate_grid_from_stars(&[star(10.0, 10.0)], 64, 64);
        let mut out = vec![7.0; 3];
        gate_band_from_grid(&grid, 64, 64, 0, 1, &mut out);
        assert_eq!(out, vec![7.0; 3]);
    }
}

/// 手动涂抹的天空/地景覆盖层。
///
/// format=1 (旧网格): cells 0=未涂 / 1=天空 / 2=地景, 长边 256 格,
/// 格间双线性过渡 (羽化宽约一格, 全分下约 24px), 行为逐式保留。
/// format=2 (像素级, v68.32): cells 为 i8 带符号 alpha 平面 (与涂抹
/// 底图同分辨率, 一像素一格): +1..=+127 天空 alpha=v/127,
/// -1..=-127 地景 alpha=|v|/127, 0=未涂。画笔硬度/羽化/强度直接
/// 写进 alpha, 引擎逐全分像素双线性采样 (边缘宽约 全分/平面 比)。
/// 融合顺序在 DP/motion/AI/guided 之后 (堆栈与预览同序), weight=1
/// 且 alpha=1 处手动完全优先; weight<1 时按比例让回自动蒙版:
///   m' = m*(1-w*(a_sky+a_gnd)) + w*a_sky
/// 天空/地景 alpha 分开采样, 交界处不互相抵消。
#[derive(Clone, Debug)]
pub struct MaskPaint {
    pub w: usize,
    pub h: usize,
    pub cells: Vec<u8>,
    /// 1=旧网格 0/1/2; 2=i8 带符号 alpha 平面。
    pub format: i32,
    /// 手动融合权重 0..1 (1=手动优先, 默认)。
    pub weight: f32,
}

impl MaskPaint {
    pub fn load(path: &str, w: i32, h: i32) -> Result<MaskPaint, String> {
        Self::load_fmt(path, w, h, 1, 1.0)
    }

    pub fn load_fmt(path: &str, w: i32, h: i32, format: i32, weight: f32) -> Result<MaskPaint, String> {
        let (w, h) = (w.max(0) as usize, h.max(0) as usize);
        let format = if format == 2 { 2 } else { 1 };
        // 像素平面允许到底图全分辨率; 总像素封顶防误传尺寸爆内存。
        let (max_dim, max_px) = if format == 2 { (16384usize, 64usize << 20) } else { (4096, 16usize << 20) };
        if w == 0 || h == 0 || w > max_dim || h > max_dim || w.checked_mul(h).map_or(true, |n| n > max_px) {
            return Err("涂抹蒙版尺寸无效".into());
        }
        let cells = std::fs::read(path).map_err(|e| format!("读取涂抹蒙版失败: {}", e))?;
        if cells.len() != w * h {
            return Err("涂抹蒙版长度与尺寸不符".into());
        }
        let weight = if weight.is_finite() { weight.clamp(0.0, 1.0) } else { 1.0 };
        Ok(MaskPaint { w, h, cells, format, weight })
    }

    pub fn has_ground(&self) -> bool {
        if self.format == 2 {
            self.cells.iter().any(|&c| (c as i8) < 0)
        } else {
            self.cells.contains(&2)
        }
    }

    pub fn any_painted(&self) -> bool {
        self.cells.iter().any(|&c| c != 0)
    }

    /// 已涂覆盖率 (alpha>0.05 的格占比), 摘要/诊断用。
    pub fn coverage_frac(&self) -> f32 {
        if self.cells.is_empty() { return 0.0; }
        let n = self.cells.iter().filter(|&&c| {
            if self.format == 2 { (c as i8).unsigned_abs() > 6 } else { c != 0 }
        }).count();
        n as f32 / self.cells.len() as f32
    }

    /// 横竖方向与成片一致才能按归一化坐标套用。
    pub fn fits(&self, w: i32, h: i32) -> bool {
        let a = self.w as f64 / self.h as f64;
        let b = w as f64 / h as f64;
        (a / b - 1.0).abs() < 0.05
    }

    /// 单格 (天空 alpha, 地景 alpha)。
    fn cell_alpha(&self, c: u8) -> (f32, f32) {
        if self.format == 2 {
            let v = c as i8 as f32 / 127.0;
            if v > 0.0 { (v, 0.0) } else { (0.0, -v) }
        } else {
            match c { 1 => (1.0, 0.0), 2 => (0.0, 1.0), _ => (0.0, 0.0) }
        }
    }

    /// 归一化坐标 (fx,fy 为平面像素坐标) 双线性采样 (sky, ground) alpha。
    fn sample(&self, fx: f32, fy: f32) -> (f32, f32) {
        let fy = fy.clamp(0.0, (self.h - 1) as f32);
        let (yi, ty) = (fy as usize, fy.fract());
        let yj = (yi + 1).min(self.h - 1);
        let fx = fx.clamp(0.0, (self.w - 1) as f32);
        let (xi, tx) = (fx as usize, fx.fract());
        let xj = (xi + 1).min(self.w - 1);
        let (mut sky, mut ground) = (0f32, 0f32);
        for (c, wt) in [
            (self.cells[yi * self.w + xi], (1.0 - tx) * (1.0 - ty)),
            (self.cells[yi * self.w + xj], tx * (1.0 - ty)),
            (self.cells[yj * self.w + xi], (1.0 - tx) * ty),
            (self.cells[yj * self.w + xj], tx * ty),
        ] {
            let (a_s, a_g) = self.cell_alpha(c);
            sky += a_s * wt;
            ground += a_g * wt;
        }
        (sky, ground)
    }

    /// 把覆盖层作用到一条蒙版带 (1 = 天空)。格间双线性过渡。
    /// format=1 且 weight=1 时与旧实现逐位一致 (alpha 只取 0/1,
    /// 乘法顺序 a*wt 与旧 wt 相加等值)。
    pub fn apply(&self, band: &mut [f32], y0: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 || self.weight <= 0.0 {
            return;
        }
        for (ly, row) in band.chunks_mut(w as usize).enumerate() {
            let fy = ((y0 as usize + ly) as f32 + 0.5) / h as f32 * self.h as f32 - 0.5;
            for (x, m) in row.iter_mut().enumerate() {
                let fx = (x as f32 + 0.5) / w as f32 * self.w as f32 - 0.5;
                let (sky, ground) = self.sample(fx, fy);
                if sky > 0.0 || ground > 0.0 {
                    if self.format == 1 && self.weight == 1.0 {
                        // 旧网格口径逐式保留, 产物逐字节不变。
                        *m = (*m * (1.0 - sky - ground).max(0.0) + sky).clamp(0.0, 1.0);
                    } else {
                        let a = (sky + ground).min(1.0) * self.weight;
                        *m = (*m * (1.0 - a).max(0.0) + sky * self.weight).clamp(0.0, 1.0);
                    }
                }
            }
        }
    }

    /// 选区权重带 (部分冻结复用同一平面): alpha=|带符号值| 双线性,
    /// 天空/地景涂抹都算选中; weight 同样缩放。format=1 时非零格
    /// alpha=1, 与旧 partial_paint_band 逐位一致。
    pub fn selection_band(&self, y0: i32, w: i32, h: i32, rows: i32) -> Vec<f32> {
        let mut band = vec![0f32; (rows.max(0) * w.max(0)) as usize];
        if w <= 0 || h <= 0 {
            return band;
        }
        for ly in 0..rows {
            let fy = ((y0 + ly) as f32 + 0.5) / h as f32 * self.h as f32 - 0.5;
            for x in 0..w as usize {
                let fx = (x as f32 + 0.5) / w as f32 * self.w as f32 - 0.5;
                let v = if self.format == 1 && self.weight == 1.0 {
                    // 旧 partial_paint_band 逐式: 非零格权重直接相加。
                    let fy_c = fy.clamp(0.0, (self.h - 1) as f32);
                    let (yi, ty) = (fy_c as usize, fy_c.fract());
                    let yj = (yi + 1).min(self.h - 1);
                    let fx_c = fx.clamp(0.0, (self.w - 1) as f32);
                    let (xi, tx) = (fx_c as usize, fx_c.fract());
                    let xj = (xi + 1).min(self.w - 1);
                    let mut acc = 0f32;
                    for (c, wt) in [
                        (self.cells[yi * self.w + xi], (1.0 - tx) * (1.0 - ty)),
                        (self.cells[yi * self.w + xj], tx * (1.0 - ty)),
                        (self.cells[yj * self.w + xi], (1.0 - tx) * ty),
                        (self.cells[yj * self.w + xj], tx * ty),
                    ] {
                        if c != 0 { acc += wt; }
                    }
                    acc.clamp(0.0, 1.0)
                } else {
                    let (sky, ground) = self.sample(fx, fy);
                    ((sky + ground).min(1.0) * self.weight).clamp(0.0, 1.0)
                };
                band[(ly * w) as usize + x] = v;
            }
        }
        band
    }

    /// 画笔落点 (format=2 平面, 规范内核; Kotlin 编辑器同式镜像)。
    /// (cx,cy) 平面像素坐标, radius 核心半径 px, hardness 0..1 为
    /// 全强核心占 radius 比例, feather px 为 radius 外的额外软边宽,
    /// opacity 0..1 单笔强度 (重复涂抹叠加趋近满 alpha),
    /// tool: +1 涂天空 / -1 涂地景 / 0 橡皮 (alpha 向 0 衰减)。
    /// 返回脏矩形 (x0,y0,x1,y1) 半开区间, 供预览增量刷新。
    pub fn stamp(&mut self, cx: f32, cy: f32, radius: f32, hardness: f32,
                 feather: f32, opacity: f32, tool: i32) -> (i32, i32, i32, i32) {
        if self.format != 2 || !cx.is_finite() || !cy.is_finite() {
            return (0, 0, 0, 0);
        }
        let r = radius.clamp(0.5, 4096.0);
        let core = r * hardness.clamp(0.0, 1.0);
        let outer = r + feather.clamp(0.0, 4096.0);
        let op = opacity.clamp(0.0, 1.0);
        let x0 = ((cx - outer).floor() as i32).max(0);
        let y0 = ((cy - outer).floor() as i32).max(0);
        let x1 = ((cx + outer).ceil() as i32 + 1).min(self.w as i32);
        let y1 = ((cy + outer).ceil() as i32 + 1).min(self.h as i32);
        if x1 <= x0 || y1 <= y0 || op <= 0.0 {
            return (0, 0, 0, 0);
        }
        let target: f32 = match tool { 1 => 127.0, -1 => -127.0, _ => 0.0 };
        for y in y0..y1 {
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let d = (dx * dx + dy * dy).sqrt();
                if d > outer { continue; }
                let a = if d <= core {
                    1.0
                } else if outer > core {
                    let t = ((d - core) / (outer - core)).clamp(0.0, 1.0);
                    1.0 - t * t * (3.0 - 2.0 * t)
                } else {
                    0.0
                } * op;
                if a <= 0.0 { continue; }
                let idx = y as usize * self.w + x as usize;
                let v = self.cells[idx] as i8 as f32;
                let nv = v + (target - v) * a;
                let q = nv.round().clamp(-127.0, 127.0) as i32;
                // 橡皮/反涂残留的 ±1 视为未涂, 免得全图留弱 alpha。
                self.cells[idx] = if q.abs() <= 1 && tool == 0 { 0 } else { q as i8 as u8 };
            }
        }
        (x0, y0, x1, y1)
    }
}

#[cfg(test)]
mod bottom_reach_tests {
    use super::*;

    fn stars(keep: impl Fn(f32, f32) -> bool) -> Vec<Star> {
        let mut v = Vec::new();
        for gy in 0..60 {
            for gx in 0..60 {
                let (x, y) = (gx as f32 * 16.0 + 4.0, gy as f32 * 16.0 + 4.0);
                // 稀疏、不规则: 每 7 个格点取一个
                if (gx * 3 + gy * 5) % 7 == 0 && keep(x, y) {
                    v.push(Star { x, y, ..Default::default() });
                }
            }
        }
        v
    }

    #[test]
    fn sky_with_sparse_bottom_is_all_sky() {
        let s = stars(|x, y| y < 800.0 || ((x / 16.0) as i32 % 2 == 0));
        assert!(estimate(&s, 960, 960).all_sky);
    }

    #[test]
    fn ground_across_or_on_one_side_is_kept() {
        assert!(!estimate(&stars(|_, y| y < 700.0), 960, 960).all_sky);
        assert!(!estimate(&stars(|x, y| x > 576.0 || y < 600.0), 960, 960).all_sky);
    }

    #[test]
    fn small_corner_ground_is_kept() {
        // 2026-12-23 真机构图: 地景只占左下约三成宽、两成高,
        // 其余列星点到底。三段 20% 规则会误判 all_sky。
        let s = stars(|x, y| !(x < 288.0 && y > 768.0));
        assert!(!estimate(&s, 960, 960).all_sky);
    }
}

#[cfg(test)]
mod paint_tests {
    use super::*;

    #[test]
    fn paint_overrides_only_painted_cells() {
        let p = MaskPaint { w: 4, h: 1, cells: vec![1, 0, 0, 2], format: 1, weight: 1.0 };
        let mut band = vec![0.3f32; 40];
        p.apply(&mut band, 0, 40, 1);
        assert_eq!(band[0], 1.0);
        assert_eq!(band[20], 0.3);
        assert_eq!(band[39], 0.0);
    }

    fn paint2(w: usize, h: usize, cells: Vec<i8>) -> MaskPaint {
        MaskPaint { w, h, cells: cells.iter().map(|&v| v as u8).collect(), format: 2, weight: 1.0 }
    }

    #[test]
    fn paint2_alpha_blends_and_weight_scales() {
        // 左半满天空 alpha, 右半半 alpha 地景; 自动蒙版 0.3
        let p = paint2(2, 1, vec![127, -64]);
        let mut band = vec![0.3f32; 2];
        p.apply(&mut band, 0, 2, 1);
        assert_eq!(band[0], 1.0, "满 alpha 手动优先");
        let expect = 0.3 * (1.0 - 64.0 / 127.0);
        assert!((band[1] - expect).abs() < 1e-6, "{} vs {}", band[1], expect);
        // weight=0.5: 满 alpha 也只拉一半
        let mut p2 = paint2(1, 1, vec![127]);
        p2.weight = 0.5;
        let mut b2 = vec![0.0f32; 1];
        p2.apply(&mut b2, 0, 1, 1);
        assert!((b2[0] - 0.5).abs() < 1e-6);
        // weight=0 完全不作用
        p2.weight = 0.0;
        let mut b3 = vec![0.3f32; 1];
        p2.apply(&mut b3, 0, 1, 1);
        assert_eq!(b3[0], 0.3);
    }

    #[test]
    fn paint2_sky_ground_boundary_no_cancellation() {
        // 相邻天空/地景满 alpha: 中点采样 sky=ground=0.5, 结果 0.5
        // 而不是抵消成未涂 (自动值 0.9 应被完全覆盖)
        let p = paint2(2, 1, vec![127, -127]);
        let (sky, ground) = p.sample(0.5, 0.0);
        assert!((sky - 0.5).abs() < 1e-6 && (ground - 0.5).abs() < 1e-6);
        assert!(p.has_ground() && p.any_painted());
    }

    #[test]
    fn paint2_selection_band_uses_abs_alpha() {
        let p = paint2(3, 1, vec![127, 0, -64]);
        let band = p.selection_band(0, 3, 1, 1);
        assert!((band[0] - 1.0).abs() < 1e-6);
        assert_eq!(band[1], 0.0);
        assert!((band[2] - 64.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn stamp_hardness_feather_erase_profile() {
        let mut p = paint2(64, 64, vec![0; 64 * 64]);
        // 硬笔: 核心内满 alpha, radius 外为 0
        p.stamp(32.0, 32.0, 10.0, 1.0, 0.0, 1.0, -1);
        assert_eq!(p.cells[32 * 64 + 32] as i8, -127);
        assert_eq!(p.cells[32 * 64 + 41] as i8, -127);
        assert_eq!(p.cells[32 * 64 + 44] as i8, 0);
        // 软笔+羽化: alpha 随距离单调衰减, 羽化区非零
        let mut q = paint2(64, 64, vec![0; 64 * 64]);
        q.stamp(32.0, 32.0, 10.0, 0.0, 10.0, 1.0, 1);
        let prof: Vec<i8> = (32..52).map(|x| q.cells[32 * 64 + x] as i8).collect();
        assert!(prof.windows(2).all(|w| w[0] >= w[1]), "单调衰减: {:?}", prof);
        assert!(prof[0] > 100 && prof[15] > 0 && prof[19] == 0, "{:?}", prof);
        // 橡皮: 满 alpha 一笔 (opacity 1, 核心) 清零; 半强度减半
        q.stamp(32.0, 32.0, 10.0, 1.0, 0.0, 1.0, 0);
        assert_eq!(q.cells[32 * 64 + 32] as i8, 0);
        let mut e = paint2(8, 8, vec![127; 64]);
        e.stamp(4.0, 4.0, 3.0, 1.0, 0.0, 0.5, 0);
        let v = e.cells[4 * 8 + 4] as i8;
        assert!((60..=68).contains(&(v as i32)), "半强度橡皮: {v}");
        // 反涂穿过零点: 地景满 alpha 涂天空半强度 -> 接近 0
        let mut f = paint2(8, 8, vec![-127; 64]);
        f.stamp(4.0, 4.0, 3.0, 1.0, 0.0, 0.5, 1);
        assert!((f.cells[4 * 8 + 4] as i8).abs() <= 1);
    }

    #[test]
    fn paint2_load_rejects_oversize_and_bad_len() {
        let dir = std::env::temp_dir().join("sf_paint2_test.u8");
        std::fs::write(&dir, [127u8, 0, 129, 0]).unwrap();
        let p = MaskPaint::load_fmt(dir.to_str().unwrap(), 2, 2, 2, 0.8).unwrap();
        assert_eq!(p.format, 2);
        assert!((p.weight - 0.8).abs() < 1e-6);
        assert!(p.has_ground());
        assert!(MaskPaint::load_fmt(dir.to_str().unwrap(), 3, 2, 2, 1.0).is_err());
        assert!(MaskPaint::load_fmt(dir.to_str().unwrap(), 20000, 2, 2, 1.0).is_err());
        assert!(MaskPaint::load_fmt(dir.to_str().unwrap(), 8192, 8192, 2, 1.0).is_err(), "64Mpx 封顶");
        let _ = std::fs::remove_file(&dir);
    }
}

#[cfg(test)]
mod semantic_v2_tests {
    use super::*;

    #[test]
    fn clamp_canopy_ground_conf_caps_sky_mask() {
        // 树冠: DP/motion 蒙版判天空 (1.0), semantic 高置信地面, 暗像素
        let m = semantic_clamp_pixel(1.0, 0.0, 1.0, Some(30.0), Some(65.0), None);
        assert!(m <= 0.05, "canopy should cap to ground: {m}");
    }

    #[test]
    fn clamp_fog_sky_conf_floors_mask() {
        // 镇安灰雾: motion 蒙版 0.37, semantic 高置信天空, 亮像素
        let m = semantic_clamp_pixel(0.37, 1.0, 1.0, Some(62.0), Some(28.0), None);
        assert!(m >= 0.95, "fog should floor to sky: {m}");
    }

    #[test]
    fn clamp_brightness_veto_protects_bright_sky_and_dark_branch() {
        // 银河亮区被 semantic 误判地面: 亮度否决, 不切
        let m = semantic_clamp_pixel(0.98, 0.0, 1.0, Some(130.0), Some(65.0), None);
        assert!(m > 0.9, "bright MW should not be capped: {m}");
        // semantic 粗格漏掉的暗细枝 (判天空): 极暗否决, 不强制天空
        let m2 = semantic_clamp_pixel(0.2, 1.0, 1.0, Some(8.0), Some(65.0), None);
        assert!(m2 < 0.35, "dark branch should not be floored: {m2}");
    }

    #[test]
    fn clamp_motion_counter_evidence_weakens_constraint() {
        // motion 强判天空时 semantic 地面 cap 被反证削弱
        let m = semantic_clamp_pixel(1.0, 0.0, 1.0, Some(30.0), Some(65.0), Some((0.9, 1.0)));
        assert!(m > 0.8, "motion sky evidence should veto cap: {m}");
        // motion 强判地面时 semantic 天空 floor 被削弱
        let m2 = semantic_clamp_pixel(0.1, 1.0, 1.0, Some(62.0), Some(28.0), Some((-0.9, 1.0)));
        assert!(m2 < 0.3, "motion ground evidence should veto floor: {m2}");
    }

    #[test]
    fn clamp_intermediate_probability_unconstrained() {
        let m = semantic_clamp_pixel(0.6, 0.5, 1.0, Some(30.0), Some(65.0), None);
        assert_eq!(m, 0.6);
    }

    #[test]
    fn fuse_v2_full_domain_flips_canopy_and_is_idempotent() {
        // 64x64 全天空蒙版, semantic 左半地面右半天空
        let (w, h) = (64i32, 64i32);
        let mut mask = vec![1.0f32; (w * h) as usize];
        let (sw, sh) = (8i32, 8i32);
        let mut sem = vec![1.0f32; (sw * sh) as usize];
        for y in 0..sh {
            for x in 0..sw / 2 {
                sem[(y * sw + x) as usize] = 0.0;
            }
        }
        // guide: 左半暗 (枝) 右半亮 (天), argb 灰
        let mut guide = vec![0i32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let v = if x < w / 2 { 25 } else { 90 };
                guide[(y * w + x) as usize] = (255 << 24) | (v << 16) | (v << 8) | v;
            }
        }
        fuse_semantic_prior_v2(&mut mask, &sem, sw, sh, w, h, 0.35, Some(&guide), None);
        assert!(mask[(32 * w + 8) as usize] < 0.1, "left canopy fg");
        assert!(mask[(32 * w + 56) as usize] > 0.95, "right sky stays");
        let once = mask.clone();
        fuse_semantic_prior_v2(&mut mask, &sem, sw, sh, w, h, 0.35, Some(&guide), None);
        assert_eq!(mask, once, "re-clamp must be idempotent");
    }

    #[test]
    fn paint_fits_portrait_landscape_direction() {
        // 批9: 竖拍涂抹 (48x64) 只能套竖拍画面, 横拍 (64x48) 必须判不一致
        let portrait = MaskPaint { w: 48, h: 64, cells: vec![0u8; 48 * 64], format: 2, weight: 1.0 };
        assert!(portrait.fits(48, 64));
        assert!(!portrait.fits(64, 48));
        let landscape = MaskPaint { w: 64, h: 48, cells: vec![0u8; 64 * 48], format: 2, weight: 1.0 };
        assert!(landscape.fits(64, 48));
        assert!(!landscape.fits(48, 64));
    }

    #[test]
    fn strength_calibration_default_is_full() {
        assert_eq!(semantic_strength(0.35), 1.0);
        assert_eq!(semantic_strength(0.0), 0.0);
        assert!((semantic_strength(0.175) - 0.5).abs() < 1e-6);
        assert_eq!(semantic_strength(0.9), 1.0);
    }
}
