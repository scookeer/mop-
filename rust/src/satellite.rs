//! 直线轨迹诊断 (v36.42, 只报告, 不改图)。
//!
//! 卫星/飞机轨迹在单帧里是一条贯穿画面的直线。σ 截断平均已把它们挡在
//! 均值之外, 但流星融合注入的是每像素的帧最大值, 长直线也会被一起注入。
//! 本模块在融合之后, 对"注入像素 + 其取最大值的帧序"按帧做霍夫直线搜索,
//! 报告每帧里最长的几条近直线 (长度/角度/命中数/密度), 供人工判断是
//! 流星还是卫星; 不修改任何像素, 默认随流星融合一并给出一行诊断。

use crate::linear::LRes;
use crate::store::BandStore;

#[derive(Clone, Debug)]
pub struct LineHit {
    pub frame: u16,
    pub len: f32,
    pub angle_deg: f32,
    pub hits: usize,
    pub density: f32,
    pub p0: (f32, f32),
    pub p1: (f32, f32),
}

/// 排除四周窄带 (px)。
pub const EDGE_BAND: i32 = 24;
const MIN_POINTS: usize = 80;
const MAX_POINTS: usize = 24000;
const RHO_BIN: f32 = 3.0;
const INLIER_DIST: f32 = 2.5;
const GAP_MAX: f32 = 40.0;
const MIN_HITS: usize = 40;
const MIN_DENSITY: f32 = 0.08;
const MAX_LINES_PER_FRAME: usize = 3;

/// 对一帧的点集找最长的若干直线 (纯函数, 便于合成测试)。
pub fn lines_in_frame(frame: u16, pts: &[(i32, i32)], w: i32, h: i32, min_len: f32) -> Vec<LineHit> {
    let mut out = Vec::new();
    if pts.len() < MIN_POINTS {
        return out;
    }
    // 过多时等间隔抽样 (只用于找方向; 内点统计用全集)
    let step = (pts.len() / MAX_POINTS).max(1);
    let mut rest: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x as f32, y as f32)).collect();
    let diag = ((w as f32).powi(2) + (h as f32).powi(2)).sqrt();
    let nrho = (2.0 * diag / RHO_BIN) as usize + 2;
    let n_ang = 180usize;
    let sins: Vec<f32> = (0..n_ang).map(|a| (a as f32).to_radians().sin()).collect();
    let coss: Vec<f32> = (0..n_ang).map(|a| (a as f32).to_radians().cos()).collect();
    for _ in 0..MAX_LINES_PER_FRAME {
        if rest.len() < MIN_POINTS {
            break;
        }
        let mut acc = vec![0u16; n_ang * nrho];
        for p in rest.iter().step_by(step) {
            for a in 0..n_ang {
                let rho = p.0 * coss[a] + p.1 * sins[a];
                let b = ((rho + diag) / RHO_BIN) as usize;
                if b < nrho {
                    acc[a * nrho + b] = acc[a * nrho + b].saturating_add(1);
                }
            }
        }
        let (mut best, mut bi) = (0u16, 0usize);
        for (i, &v) in acc.iter().enumerate() {
            if v > best {
                best = v;
                bi = i;
            }
        }
        if (best as usize) * step < MIN_HITS {
            break;
        }
        let (a0, b0) = (bi / nrho, bi % nrho);
        let rho0 = b0 as f32 * RHO_BIN - diag + RHO_BIN / 2.0;
        let (c, s) = (coss[a0], sins[a0]);
        // 内点 (到直线距离) 与沿线坐标 t (方向 (-s, c))
        let mut tt: Vec<(f32, usize)> = Vec::new();
        for (i, p) in rest.iter().enumerate() {
            let d = (p.0 * c + p.1 * s - rho0).abs();
            if d <= INLIER_DIST {
                tt.push((-p.0 * s + p.1 * c, i));
            }
        }
        if tt.len() < MIN_HITS {
            break;
        }
        tt.sort_by(|a, b| a.0.total_cmp(&b.0));
        // 最长的"间隙 ≤ GAP_MAX"连续段
        let (mut s0, mut best_lo, mut best_hi) = (0usize, 0usize, 0usize);
        let mut best_len = -1f32;
        for k in 1..=tt.len() {
            if k == tt.len() || tt[k].0 - tt[k - 1].0 > GAP_MAX {
                let l = tt[k - 1].0 - tt[s0].0;
                if l > best_len {
                    best_len = l;
                    best_lo = s0;
                    best_hi = k - 1;
                }
                s0 = k;
            }
        }
        let hits = best_hi - best_lo + 1;
        let dens = hits as f32 / best_len.max(1.0);
        if best_len >= min_len && hits >= MIN_HITS && dens >= MIN_DENSITY {
            let tlo = tt[best_lo].0;
            let thi = tt[best_hi].0;
            // 直线上两端点 (沿线坐标 t, 垂足 rho0)
            let pt = |t: f32| (rho0 * c - t * s, rho0 * s + t * c);
            out.push(LineHit {
                frame,
                len: best_len,
                angle_deg: ((a0 as f32 + 90.0) % 180.0),
                hits,
                density: dens,
                p0: pt(tlo),
                p1: pt(thi),
            });
        }
        // 移除这条直线的内点后继续找下一条
        let mut kill = vec![false; rest.len()];
        for &(_, i) in tt.iter() {
            kill[i] = true;
        }
        let mut k = 0;
        rest.retain(|_| {
            let keep = !kill[k];
            k += 1;
            keep
        });
        if best_len < min_len {
            // 峰值不够长: 后面的更弱, 不必再找
            break;
        }
    }
    out
}

/// 从注入掩膜 (主档 + 弱信号) 与"最大值帧序"平面收集点, 逐帧找直线。
#[allow(clippy::too_many_arguments)]
pub fn scan_injection_lines(
    st: &mut BandStore,
    p_mask: i32,
    p_weak: i32,
    p_arg: i32,
    w: i32,
    h: i32,
    min_len: f32,
) -> LRes<(Vec<LineHit>, i64)> {
    const BAND: i32 = 128;
    let mut edge_count = 0i64;
    // 帧桶按需增长: >255 帧不再全撞入 255 桶 (p_arg 为 U16 平面)。
    let mut by_frame: Vec<Vec<(i32, i32)>> = Vec::new();
    let mut m = vec![0u8; (BAND * w) as usize];
    let mut wk = vec![0u8; (BAND * w) as usize];
    let mut ag = vec![0u16; (BAND * w) as usize];
    let mut y0 = 0;
    while y0 < h {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        st.read_band_b(p_mask, y0, &mut m[..n], rows).map_err(|e| e.to_string())?;
        if p_weak >= 0 {
            st.read_band_b(p_weak, y0, &mut wk[..n], rows).map_err(|e| e.to_string())?;
        } else {
            wk[..n].fill(0);
        }
        st.read_band_h(p_arg, y0, &mut ag[..n], rows).map_err(|e| e.to_string())?;
        for j in 0..n {
            if m[j] != 0 || wk[j] != 0 {
                let (x, y) = ((j as i32) % w, y0 + (j as i32) / w);
                // 四周窄带: 对齐位移使边缘覆盖不一致, 注入呈沿边竖/横线, 不是真轨迹; 单独计数
                if x < EDGE_BAND || y < EDGE_BAND || x >= w - EDGE_BAND || y >= h - EDGE_BAND {
                    edge_count += 1;
                    continue;
                }
                let fi = ag[j] as usize;
                if fi >= by_frame.len() { by_frame.resize_with(fi + 1, Vec::new); }
                by_frame[fi].push((x, y));
            }
        }
        y0 += rows;
    }
    let mut all = Vec::new();
    for (f, pts) in by_frame.iter().enumerate() {
        all.extend(lines_in_frame(f as u16, pts, w, h, min_len));
    }
    all.sort_by(|a, b| b.len.total_cmp(&a.len));
    Ok((all, edge_count))
}

/// 一条保留下来的轨迹。
#[derive(Clone, Debug)]
pub struct Trail {
    /// 引擎帧序
    pub frame: u16,
    pub p0: (f32, f32),
    pub p1: (f32, f32),
    /// 疑似飞机/卫星 (跨帧接续或频闪虚线)
    pub craft: bool,
    /// 判定依据, 流星为空串
    pub why: &'static str,
    /// 注入像素 (y*w+x)
    pub px: Vec<u32>,
    /// 与 px 对应的 "融合后 - 融合前" 线性增量
    pub delta: Vec<[f32; 3]>,
    /// `px` 外扩 5 像素后的覆盖范围, 及其融合前 (均值堆栈) 的值。
    pub cov: Vec<u32>,
    pub before: Vec<[f32; 3]>,
}

impl Trail {
    pub fn len(&self) -> f32 {
        ((self.p1.0 - self.p0.0).powi(2) + (self.p1.1 - self.p0.1).powi(2)).sqrt()
    }
    /// (起点, 单位向量)
    fn axis(&self) -> ((f32, f32), (f32, f32)) {
        let l = self.len().max(1.0);
        (self.p0, ((self.p1.0 - self.p0.0) / l, (self.p1.1 - self.p0.1) / l))
    }
}

/// 流星头尾方向判定: 沿轨两端 (t<0.2 / t>0.8) 增量亮度均值比。
/// 返回 (head, ratio): head=0 头在 p0 端, 1 头在 p1 端, -1 未知
/// (比值 <1.15、样本不足或轨迹贴画幅边截断时不编造方向, 渲染端
/// 整条快速淡入)。阈值/贴边守卫由真实轨迹验证定版: 英仙座未贴边
/// 13 条判出 9 全对 0 反, 判反的 2 条均为贴边截断 (见副本
/// direction-validation.md)。
pub fn head_direction(t: &Trail, w: i32, h: i32) -> (i32, f32) {
    if t.px.len() < 20 || t.delta.len() != t.px.len() || w <= 0 || h <= 0 {
        return (-1, 1.0);
    }
    let edge = |p: (f32, f32)| p.0 <= 2.0 || p.1 <= 2.0
        || p.0 >= (w - 3) as f32 || p.1 >= (h - 3) as f32;
    if edge(t.p0) || edge(t.p1) {
        return (-1, 1.0);
    }
    let axis = t.axis();
    let len = t.len().max(1.0);
    let (mut s0, mut n0, mut s1, mut n1) = (0f64, 0u32, 0f64, 0u32);
    for (&i, d) in t.px.iter().zip(&t.delta) {
        let p = ((i % w as u32) as f32, (i / w as u32) as f32);
        let tt = project(axis, p).0 / len;
        let lum = (0.299 * d[0] + 0.587 * d[1] + 0.114 * d[2]).max(0.0) as f64;
        if tt < 0.2 { s0 += lum; n0 += 1; }
        else if tt > 0.8 { s1 += lum; n1 += 1; }
    }
    if n0 < 5 || n1 < 5 { return (-1, 1.0); }
    let (m0, m1) = (s0 / n0 as f64, s1 / n1 as f64);
    if m0 <= 0.0 || m1 <= 0.0 { return (-1, 1.0); }
    let ratio = (m0.max(m1) / m0.min(m1)) as f32;
    if ratio < 1.15 { (-1, ratio) } else if m0 > m1 { (0, ratio) } else { (1, ratio) }
}

/// 点到直线的 (沿线坐标, 垂距)。
fn project(axis: ((f32, f32), (f32, f32)), p: (f32, f32)) -> (f32, f32) {
    let ((ox, oy), (ux, uy)) = axis;
    let (dx, dy) = (p.0 - ox, p.1 - oy);
    (dx * ux + dy * uy, -dx * uy + dy * ux)
}

/// 两条线段是否近似共线: 夹角小于 `max_deg`, 且短的两端距长线不超过 `max_d`。
fn collinear(a: &Trail, b: &Trail, max_deg: f32, max_d: f32) -> bool {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let (_, u) = long.axis();
    let (_, v) = short.axis();
    let cos = (u.0 * v.0 + u.1 * v.1).abs();
    cos >= max_deg.to_radians().cos()
        && project(long.axis(), short.p0).1.abs() <= max_d
        && project(long.axis(), short.p1).1.abs() <= max_d
}

/// 两条共线线段沿线的空隙 (重叠时为负)。
fn axial_gap(a: &Trail, b: &Trail) -> f32 {
    let ax = a.axis();
    let (t0, t1) = (project(ax, b.p0).0, project(ax, b.p1).0);
    (t0.min(t1) - a.len()).max(-t0.max(t1))
}

/// 同一帧内的重复/分段检出合并成一条。
fn merge_segments(frame: u16, segs: &[((f32, f32), (f32, f32))]) -> Vec<Trail> {
    let mk = |p0, p1| Trail { frame, p0, p1, craft: false, why: "", px: Vec::new(), delta: Vec::new(), cov: Vec::new(), before: Vec::new() };
    let mut all: Vec<Trail> = segs.iter().map(|&(a, b)| mk(a, b)).collect();
    all.sort_by(|a, b| b.len().total_cmp(&a.len()));
    let mut out: Vec<Trail> = Vec::new();
    for s in all {
        match out.iter_mut().find(|t| collinear(t, &s, 6.0, 12.0) && axial_gap(t, &s) < 80.0) {
            Some(t) => {
                let ax = t.axis();
                let ends = [t.p0, t.p1, s.p0, s.p1];
                let ts: Vec<f32> = ends.iter().map(|&p| project(ax, p).0).collect();
                let lo = ts.iter().cloned().fold(f32::MAX, f32::min);
                let hi = ts.iter().cloned().fold(f32::MIN, f32::max);
                let at = |v: f32| (ax.0 .0 + v * ax.1 .0, ax.0 .1 + v * ax.1 .1);
                t.p0 = at(lo);
                t.p1 = at(hi);
            }
            None => out.push(s),
        }
    }
    out
}

/// 沿轨迹的亮度是否为规则虚线 (频闪灯)。
fn is_strobe(t: &Trail, w: i32) -> bool {
    let ax = t.axis();
    let n = t.len() as usize + 1;
    if n < 40 {
        return false;
    }
    let mut prof = vec![0f32; n];
    for (&i, d) in t.px.iter().zip(&t.delta) {
        let p = ((i % w as u32) as f32, (i / w as u32) as f32);
        let s = project(ax, p).0.round();
        if s >= 0.0 && (s as usize) < n {
            // v68.34: 剖面取 max 通道增量而非仅 G。飞机红/绿
            // 航行灯交替闪, 红段 G 增量低, 旧 G 剖面把红段当
            // 暗隙、亮段起点数与规则性双双失真 (镇安帧69 长
            // 338px 红绿虚线在 v68.33 max 羽化守卫改动后漏判
            // 为流星并被缺口回填成实线, 剔除 54->53)。
            prof[s as usize] += d[0].max(d[1]).max(d[2]).max(0.0);
        }
    }
    let mut lit: Vec<f32> = prof.iter().cloned().filter(|&v| v > 0.0).collect();
    if lit.is_empty() {
        return false;
    }
    lit.sort_by(|a, b| a.total_cmp(b));
    let thr = 0.25 * lit[lit.len() / 2];
    // 亮段起点 (亮段至少 2px, 段间暗隙至少 4px)
    let mut starts: Vec<usize> = Vec::new();
    let (mut run, mut dark) = (0usize, 4usize);
    for (k, &v) in prof.iter().enumerate() {
        if v > thr {
            run += 1;
            if run == 2 && dark >= 4 {
                starts.push(k);
                dark = 0;
            } else if run >= 2 {
                dark = 0;
            }
        } else {
            run = 0;
            dark += 1;
        }
    }
    if starts.len() >= 5 {
        let steps: Vec<f32> = starts.windows(2).map(|p| (p[1] - p[0]) as f32).collect();
        let mean = steps.iter().sum::<f32>() / steps.len() as f32;
        let var = steps.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / steps.len() as f32;
        if var.sqrt() < 0.3 * mean {
            return true;
        }
    }
    // v68.34 虚线占空比判据 (规则性判据的兜底): 长轨迹
    // (>=200px) 沿线亮占空比低且有多段真实暗隙 = 频闪虚线,
    // 即使闪烁间隔不规则 (曝光/遮挡) 也判飞机。真流星沿线
    // 连续发光, 占空比接近 1 (星点否决打断的暗隙通常 <6px
    // 且段数少); 门限: 占空比 <=0.72、暗隙 (>=6px) >=3 段、
    // 亮段 >=4 段。SF_STROBE_DASH=0 关此兜底回旧判据。
    if t.len() < 200.0
        || std::env::var("SF_STROBE_DASH").map(|v| v == "0").unwrap_or(false)
    {
        return false;
    }
    let lit_frac = prof.iter().filter(|&&v| v > thr).count() as f32 / prof.len() as f32;
    let (mut dark_runs, mut dark_len) = (0usize, 0usize);
    for &v in prof.iter() {
        if v > thr {
            if dark_len >= 6 {
                dark_runs += 1;
            }
            dark_len = 0;
        } else {
            dark_len += 1;
        }
    }
    lit_frac <= 0.72 && dark_runs >= 3 && starts.len() >= 4
}

/// 共线守卫参数 (craft 误判归因 + 镇安分布定门, 2026-12-28):
/// axial_gap 800→200 (镇安 12 链 60 段相邻 gap max 149.7px, 200 零漏判
/// 且有余量; 合成 35 条触发对隙 229–472 全被切断); 垂距 45px/夹角
/// 3.5°/|df|<=4 不变。链>=3 才按接续判 craft; 孤立双段仅当
/// gap<100 且表观速度 (段中心位移/|df|) >=300px/帧 才判 — 300 约为
/// 镇安相邻段速度 p70 (p50=222, p75=326, p90=388), 双段真飞机多为
/// 快机短隙, 慢速双段与偶然共线双流星不再误杀 (代价: 慢速双段飞机
/// 漏判, 镇安 4 条双段链中 3 条速度 54–133 将保留)。
const CRAFT_GAP: f32 = 200.0;
const CRAFT_PAIR_GAP: f32 = 100.0;
const CRAFT_PAIR_SPEED: f32 = 300.0;
const CRAFT_CHAIN_MIN: usize = 3;
/// 推进单调容差: 段中心投影允许的逆行量 (与垂距门同量级, 吸收端点估计误差)。
const CRAFT_ADV_TOL: f32 = 45.0;

/// classify 诊断 (diag/summary 明示 requested/effective/判定原因分类, 不静默)。
/// 计数均为"判定 craft"条数; 是否实际删除由调用方在 summary_line 传入
/// keep_craft 与实际删除条数后如实呈现, 不把判定写成已删除。
#[derive(Clone, Debug, Default)]
pub struct CraftDiag {
    /// 候选边数 (candidate_edges: 共线接续边条数, 非候选对/分量数)。
    pub candidate_edges: usize,
    pub chain_judged: usize,
    pub pair_judged: usize,
    pub strobe_judged: usize,
    /// 方向不明但已按双段高速小隙门判定的孤立双段对数
    /// (单对无行进方向参照, 判定依据是速度/隙而非方向)。
    pub direction_unknown_judged_pairs: usize,
    /// 真方向不明而保守未判的连通分量数 (正/反单调子序列等长,
    /// 或单调子序列不足 2 段); 不含双段 (双段未判归 pair_missed_*)。
    pub direction_unknown_unjudged_components: usize,
    /// 未达双段门 (gap>=100 或 speed<300) 而保留的双段对数:
    /// 疑似漏检飞行器计数, 仅 diag 可见, 不改变判定。
    /// 频闪等后续判据已判 craft 的对不计 (非漏检)。
    pub pair_missed_retained_pairs: usize,
    /// 上述漏检对中 speed<300 的对数 (与 gap 原因可重叠)。
    pub pair_missed_speed_below_pairs: usize,
    /// 上述漏检对中 gap>=100 的对数 (与速度原因可重叠)。
    pub pair_missed_gap_at_or_above_pairs: usize,
    /// 漏检对表观速度分布 (px/帧): min/中位/max, 无漏检对时 0。
    pub pair_missed_speed_min: f32,
    pub pair_missed_speed_median: f32,
    pub pair_missed_speed_max: f32,
    /// 漏检对速度分桶对数: [<100, 100-299, >=300] px/帧。
    pub pair_missed_speed_buckets: [usize; 3],
    /// 速度一致性只记录不判: 已判接续边表观速度中位/最大 (px/帧), 无边时 0。
    pub speed_median: f32,
    pub speed_max: f32,
}

impl CraftDiag {
    pub fn judged_total(&self) -> usize {
        self.chain_judged + self.pair_judged + self.strobe_judged
    }

    /// keep_craft=true (SF_KEEP_CRAFT=1) 或实际删除为 0 时如实报未删除,
    /// 不得把判定计数报成 removed/剔除; effective 不写死为 requested。
    pub fn summary_line(&self, keep_craft: bool, removed_trails: usize) -> String {
        let judged = self.judged_total();
        let (effective, verb) = if keep_craft {
            (format!("SF_KEEP_CRAFT=1保留判定craft(实际删除{}条,未删除)", removed_trails),
             "判定craft未删除")
        } else if judged == 0 {
            (format!("无判定craft(实际删除{}条)", removed_trails), "判定craft")
        } else if removed_trails == judged {
            (format!("删除判定craft(实际删除{}/判定{}条)", removed_trails, judged),
             "实际删除")
        } else {
            (format!("删除判定craft(实际删除{}/判定{}条,未全删)", removed_trails, judged),
             "判定craft")
        };
        format!(
            "craft守卫: requested=gap<{:.0}/chain>={}/pair(gap<{:.0},speed>={:.0}px/帧) \
             effective={}; candidate_edges候选边{}(边数) {} 链{} 双段高速{} 频闪{}; \
             direction_unknown_judged_pairs方向不明已判定双段{}对 \
             direction_unknown_unjudged_components方向不明保守未判分量{}; \
             pair_missed_retained未达双段门保留双段{}对(speed<{:.0}:{}对 gap>={:.0}:{}对,原因可重叠) \
             漏检速度分布px/帧 min{:.0}/中位{:.0}/max{:.0} [<100:{} 100-299:{} >=300:{}]; \
             接续边速度中位{:.0}/最大{:.0}px/帧(只记录)\n",
            CRAFT_GAP, CRAFT_CHAIN_MIN, CRAFT_PAIR_GAP, CRAFT_PAIR_SPEED,
            effective, self.candidate_edges, verb,
            self.chain_judged, self.pair_judged, self.strobe_judged,
            self.direction_unknown_judged_pairs,
            self.direction_unknown_unjudged_components,
            self.pair_missed_retained_pairs,
            CRAFT_PAIR_SPEED, self.pair_missed_speed_below_pairs,
            CRAFT_PAIR_GAP, self.pair_missed_gap_at_or_above_pairs,
            self.pair_missed_speed_min, self.pair_missed_speed_median,
            self.pair_missed_speed_max,
            self.pair_missed_speed_buckets[0], self.pair_missed_speed_buckets[1],
            self.pair_missed_speed_buckets[2],
            self.speed_median, self.speed_max
        )
    }
}

fn trail_center(t: &Trail) -> (f32, f32) {
    ((t.p0.0 + t.p1.0) / 2.0, (t.p0.1 + t.p1.1) / 2.0)
}

/// 标记疑似飞机/卫星: 共线接续链 (链>=3 且推进方向一致), 或孤立
/// 双段高速小隙接续, 或规则频闪。不按颜色判断 — 流星本身就常从绿过渡到红。
/// 推进方向用帧序+段中心位移在链内判定: 后帧段中心须沿主方向单调
/// 前进 (容差 CRAFT_ADV_TOL), 反序段不判; 正/反最长单调子序列等长
/// = 真方向不明, 保守整链不判。孤立双段无方向参照, 只按速度/隙判,
/// diag 分开记已判定双段与未达门保留双段。速度一致性只记录不判。
pub fn classify_with_diag(trails: &mut [Trail], w: i32) -> CraftDiag {
    let mut diag = CraftDiag::default();
    // 候选边: 异帧 |df|<=4, 共线 3.5°/45px, axial_gap<200 (重叠为负也算)。
    // 垂距/角度门沿用镇安实测 (相邻段夹角 2-3 度, 短段端点距长段
    // 轴线 28-39px, 20px 门会漏判首段)。
    let mut edges: Vec<(usize, usize, f32, f32)> = Vec::new(); // (i,j,gap,speed)
    for i in 0..trails.len() {
        for j in i + 1..trails.len() {
            let (a, b) = (&trails[i], &trails[j]);
            let df = (a.frame as i32 - b.frame as i32).abs();
            if a.frame != b.frame && df <= 4
                && collinear(a, b, 3.5, 45.0) && axial_gap(a, b) < CRAFT_GAP {
                let (ca, cb) = (trail_center(a), trail_center(b));
                let speed = ((cb.0 - ca.0).powi(2) + (cb.1 - ca.1).powi(2)).sqrt() / df as f32;
                edges.push((i, j, axial_gap(a, b), speed));
            }
        }
    }
    diag.candidate_edges = edges.len();
    // 连通分量
    let mut parent: Vec<usize> = (0..trails.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x { let n = p[x]; p[x] = p[n]; x = n; } x
    }
    for &(i, j, _, _) in &edges {
        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
        if a != b { parent[a] = b; }
    }
    let mut comps: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for &(i, j, _, _) in &edges {
        let r = find(&mut parent, i);
        for k in [i, j] {
            let v = comps.entry(r).or_default();
            if !v.contains(&k) { v.push(k); }
        }
    }
    let mut judged_speeds: Vec<f32> = Vec::new();
    // 未达双段门的双段 (成员, gap, speed): 频闪判定后过滤已判者再计漏检。
    let mut missed_pairs: Vec<(usize, usize, f32, f32)> = Vec::new();
    let edge_of = |x: usize, y: usize| edges.iter().find(|&&(i, j, _, _)| (i == x && j == y) || (i == y && j == x));
    for members in comps.values() {
        if members.len() == 2 {
            // 孤立双段: 无方向参照, 仅高速小隙判; 已判与未判分开记
            if let Some(&(_, _, gap, speed)) = edge_of(members[0], members[1]) {
                if gap < CRAFT_PAIR_GAP && speed >= CRAFT_PAIR_SPEED {
                    for &k in members {
                        trails[k].craft = true;
                        trails[k].why = "跨帧接续";
                    }
                    diag.pair_judged += 2;
                    diag.direction_unknown_judged_pairs += 1;
                    judged_speeds.push(speed);
                } else {
                    missed_pairs.push((members[0], members[1], gap, speed));
                }
            }
            continue;
        }
        // 链>=3: 以最长段轴线投影段中心, 按帧序查推进单调性
        let longest = *members.iter().max_by(|&&x, &&y| trails[x].len().total_cmp(&trails[y].len())).unwrap();
        let ax = trails[longest].axis();
        let proj = |k: usize| project(ax, trail_center(&trails[k])).0;
        let mut order: Vec<usize> = members.clone();
        order.sort_by_key(|&k| trails[k].frame);
        // 主方向与单调子序列: 分别求帧序投影的最长正/反单调子序列
        // (容差 CRAFT_ADV_TOL), 长者定方向; 等长 = 真方向不明, 保守不判。
        // 最长子序列可跳过离群首点 (如投影 1000,0,370,740 取 0,370,740),
        // 不被首点锚死而漏掉真链 (旧贪心从首点出发只剩 1 段)。
        let proj_vals: Vec<f32> = order.iter().map(|&k| proj(k)).collect();
        let fwd = longest_monotonic(&proj_vals, 1.0);
        let back = longest_monotonic(&proj_vals, -1.0);
        if fwd.len() == back.len() {
            diag.direction_unknown_unjudged_components += 1;
            continue;
        }
        let best = if fwd.len() > back.len() { fwd } else { back };
        let kept: Vec<usize> = best.iter().map(|&i| order[i]).collect();
        if kept.len() >= CRAFT_CHAIN_MIN {
            for &k in &kept {
                trails[k].craft = true;
                trails[k].why = "跨帧接续";
            }
            diag.chain_judged += kept.len();
            for &(i, j, _, speed) in &edges {
                if kept.contains(&i) && kept.contains(&j) { judged_speeds.push(speed); }
            }
        } else if kept.len() == 2 {
            // 单调子链只剩双段: 回落双段高速小隙规则 (方向已由链内
            // 单调性给出, 不记方向不明; 未达门记漏检双段)
            match edge_of(kept[0], kept[1]) {
                Some(&(_, _, gap, speed))
                    if gap < CRAFT_PAIR_GAP && speed >= CRAFT_PAIR_SPEED =>
                {
                    for &k in &kept {
                        trails[k].craft = true;
                        trails[k].why = "跨帧接续";
                    }
                    diag.pair_judged += 2;
                    judged_speeds.push(speed);
                }
                Some(&(_, _, gap, speed)) => {
                    missed_pairs.push((kept[0], kept[1], gap, speed));
                }
                None => {
                    // 无直接候选边 (gap>=200 等): 只记漏检 diag, 不判
                    let (a, b) = (&trails[kept[0]], &trails[kept[1]]);
                    let df = (a.frame as i32 - b.frame as i32).abs().max(1) as f32;
                    let (ca, cb) = (trail_center(a), trail_center(b));
                    let speed = ((cb.0 - ca.0).powi(2) + (cb.1 - ca.1).powi(2)).sqrt() / df;
                    missed_pairs.push((kept[0], kept[1], axial_gap(a, b), speed));
                }
            }
        } else {
            diag.direction_unknown_unjudged_components += 1;
        }
    }
    if !judged_speeds.is_empty() {
        judged_speeds.sort_by(|a, b| a.total_cmp(b));
        diag.speed_median = judged_speeds[judged_speeds.len() / 2];
        diag.speed_max = *judged_speeds.last().unwrap();
    }
    for t in trails.iter_mut() {
        if !t.craft && is_strobe(t, w) {
            t.craft = true;
            t.why = "频闪虚线";
            diag.strobe_judged += 1;
        }
    }
    // 漏检双段: 未达双段门且频闪后仍至少一段保留者 (两段均已判非漏检)
    let mut missed_speeds: Vec<f32> = Vec::new();
    for &(x, y, gap, speed) in &missed_pairs {
        if trails[x].craft && trails[y].craft { continue; }
        diag.pair_missed_retained_pairs += 1;
        if speed < CRAFT_PAIR_SPEED { diag.pair_missed_speed_below_pairs += 1; }
        if gap >= CRAFT_PAIR_GAP { diag.pair_missed_gap_at_or_above_pairs += 1; }
        let bucket = if speed < 100.0 { 0 } else if speed < CRAFT_PAIR_SPEED { 1 } else { 2 };
        diag.pair_missed_speed_buckets[bucket] += 1;
        missed_speeds.push(speed);
    }
    if !missed_speeds.is_empty() {
        missed_speeds.sort_by(|a, b| a.total_cmp(b));
        diag.pair_missed_speed_min = missed_speeds[0];
        diag.pair_missed_speed_median = missed_speeds[missed_speeds.len() / 2];
        diag.pair_missed_speed_max = *missed_speeds.last().unwrap();
    }
    diag
}

/// 帧序投影的最长单调子序列 (sign=+1 非递减 / -1 非递增, 容差
/// CRAFT_ADV_TOL), 返回下标序列。O(n^2) DP, 分量规模小。
/// 可跳过任意离群点 (含首点), 不锚死在首点上。
fn longest_monotonic(vals: &[f32], sign: f32) -> Vec<usize> {
    let n = vals.len();
    if n == 0 { return Vec::new(); }
    let (mut len, mut prev) = (vec![1usize; n], vec![usize::MAX; n]);
    for i in 0..n {
        for j in 0..i {
            if sign * vals[i] >= sign * vals[j] - CRAFT_ADV_TOL && len[j] + 1 > len[i] {
                len[i] = len[j] + 1;
                prev[i] = j;
            }
        }
    }
    let mut end = 0;
    for i in 1..n { if len[i] > len[end] { end = i; } }
    let mut out = Vec::new();
    let mut cur = end;
    loop {
        out.push(cur);
        if prev[cur] == usize::MAX { break; }
        cur = prev[cur];
    }
    out.reverse();
    out
}

pub fn classify(trails: &mut [Trail], w: i32) {
    let _ = classify_with_diag(trails, w);
}

/// R56: 默认自动剔除疑似飞机/卫星轨迹 (`craft == true`)，把对应像素精确还原到
/// 融合前均值堆栈值 (`p_before`)，并清空主档/弱信号掩码，避免频闪虚线与飞机尾迹污染成片。
/// 返回 (剔除条数, 还原像素数)。
pub fn revert_craft_trails(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_before: [i32; 3],
    p_mask: i32,
    p_weak: i32,
    trails: &mut Vec<Trail>,
    w: i32,
) -> LRes<(usize, i32)> {
    let mut bad_px: Vec<u32> = Vec::new();
    let mut removed_trails = 0usize;
    for t in trails.iter() {
        if t.craft {
            removed_trails += 1;
            bad_px.extend(t.px.iter().copied());
        }
    }
    if removed_trails == 0 {
        return Ok((0, 0));
    }
    bad_px.sort_unstable();
    bad_px.dedup();
    let mut row = vec![0f32; w as usize];
    let mut old = vec![0f32; w as usize];
    let mut mk = vec![0u8; w as usize];
    let mut wk = vec![0u8; w as usize];
    let mut k = 0usize;
    while k < bad_px.len() {
        let y = (bad_px[k] / w as u32) as i32;
        let mut e = k;
        while e < bad_px.len() && (bad_px[e] / w as u32) as i32 == y {
            e += 1;
        }
        for c in 0..3 {
            st.read_band_f(p_img[c], y, &mut row, 1).map_err(|e| e.to_string())?;
            st.read_band_f(p_before[c], y, &mut old, 1).map_err(|e| e.to_string())?;
            for &idx in &bad_px[k..e] {
                let x = (idx % w as u32) as usize;
                row[x] = old[x];
            }
            st.write_band_f(p_img[c], y, &row, 1).map_err(|e| e.to_string())?;
        }
        st.read_band_b(p_mask, y, &mut mk, 1).map_err(|e| e.to_string())?;
        st.read_band_b(p_weak, y, &mut wk, 1).map_err(|e| e.to_string())?;
        for &idx in &bad_px[k..e] {
            let x = (idx % w as u32) as usize;
            mk[x] = 0;
            wk[x] = 0;
        }
        st.write_band_b(p_mask, y, &mk, 1).map_err(|e| e.to_string())?;
        st.write_band_b(p_weak, y, &wk, 1).map_err(|e| e.to_string())?;
        k = e;
    }
    trails.retain(|t| !t.craft);
    Ok((removed_trails, bad_px.len() as i32))
}

/// 保留下来的轨迹统计。
pub struct Kept {
    pub list: Vec<Trail>,
    pub main_px: i32,
    pub weak_px: i32,
}

/// 判为轨迹的霍夫直线最低密度 (命中/px); 实机传感器竖线误检约 0.1–0.2, 流星 >1。
const TRAIL_DENSITY: f32 = 0.5;
const BLOB_MIN_LEN: f32 = 60.0;
const BLOB_MIN_ASPECT: f32 = 6.0;
/// A (弱流星保留): blob 门放宽 60→40px、长宽比 6→4.5,
/// 默认开, SF_BLOB_A=0 关 (用户 2026-12-28 拍板 A+B+D 默认全开)。
/// 依据: 本机四臂 A 在审计集零增益零误留 (M4 碎块长 24/33px 仍不过
/// 40, 靠 B 桥接救回); yanglei 合成完整短迹档 A 多救 50–65px 五条
/// 零新增误留; cd li 真实集只 A 成片与 baseline 逐字节一致。
fn blob_a_enabled() -> bool {
    !std::env::var("SF_BLOB_A").map(|v| v == "0").unwrap_or(false)
}
fn blob_gate() -> (f32, f32) {
    if blob_a_enabled() {
        (40.0, 4.5)
    } else {
        (BLOB_MIN_LEN, BLOB_MIN_ASPECT)
    }
}
/// 弱流星 A/B 状态 (diag/summary 明示 requested/effective, 不静默):
/// (A 开, B 开, blob 门长, blob 门长宽比)。env 为唯一请求源,
/// requested 与 effective 同源同值。
pub fn blob_ab_state() -> (bool, bool, f32, f32) {
    let (min_len, min_aspect) = blob_gate();
    (blob_a_enabled(), blob_bridge_enabled(), min_len, min_aspect)
}
/// B (弱流星四臂验证): 注入保连通 = 共线碎片桥接, 默认开,
/// SF_BLOB_BRIDGE=0 关。实测 M4 注入像素碎成两块细长碎片
/// (长 24/33px、长宽比 4.0/5.1), 沿轨迹共线、轴向断口约 5px
/// (星点否决圆盘/支撑门挖洞形态), 单块均不过 blob 门整条被撤销。
/// 桥接只合并分组、不新增注入像素、不降注入门: 碎片须细长
/// (长>=15px、长宽比>=3、n>=20), 合并后仍须整体过 blob 门;
/// 圆 blob/孤立噪声进不了碎片池, 不会被桥接保留。
fn blob_bridge_enabled() -> bool {
    !std::env::var("SF_BLOB_BRIDGE").map(|v| v == "0").unwrap_or(false)
}
const CORRIDOR: f32 = 8.0;
const END_EXTEND: f32 = 40.0;

/// 连通块主轴统计: (中心, 主轴单位向量, 轴向 lo/hi, 长, 长宽比)
fn comp_axis(comp: &[(i32, i32)]) -> ((f64, f64), (f64, f64), f64, f64, f32, f32) {
    let n = comp.len() as f64;
    let mx = comp.iter().map(|p| p.0 as f64).sum::<f64>() / n;
    let my = comp.iter().map(|p| p.1 as f64).sum::<f64>() / n;
    let (mut xx, mut yy, mut xy) = (0f64, 0f64, 0f64);
    for &(x, y) in comp {
        let (dx, dy) = (x as f64 - mx, y as f64 - my);
        xx += dx * dx / n;
        yy += dy * dy / n;
        xy += dx * dy / n;
    }
    let th = 0.5 * (2.0 * xy).atan2(xx - yy);
    let (c, s) = (th.cos(), th.sin());
    let (mut lo, mut hi, mut wide) = (0f64, 0f64, 0f64);
    for &(x, y) in comp {
        let (dx, dy) = (x as f64 - mx, y as f64 - my);
        let t = dx * c + dy * s;
        lo = lo.min(t);
        hi = hi.max(t);
        wide = wide.max((-dx * s + dy * c).abs());
    }
    let len = (hi - lo) as f32;
    let aspect = len / (2.0 * wide as f32 + 1.0);
    ((mx, my), (c, s), lo, hi, len, aspect)
}

/// 细长连通块 (短流星) -> 两端点。
fn blob_segments(frame: usize, pts: &[(i32, i32)]) -> Vec<((f32, f32), (f32, f32))> {
    let (min_len, min_aspect) = blob_gate();
    blob_segments_with(frame, pts, min_len, min_aspect, blob_bridge_enabled(),
        std::env::var_os("SF_BLOB_DEBUG").is_some())
}

fn blob_segments_with(
    frame: usize,
    pts: &[(i32, i32)],
    min_len: f32,
    min_aspect: f32,
    bridge: bool,
    debug: bool,
) -> Vec<((f32, f32), (f32, f32))> {
    let mut left: std::collections::BTreeSet<(i32, i32)> = pts.iter().copied().collect();
    // 候选块: 过门块 + (bridge 时) 细长碎片; 其余直接丢弃
    struct Cand {
        comp: Vec<(i32, i32)>,
        center: (f64, f64),
        axis: (f64, f64),
        lo: f64,
        hi: f64,
        len: f32,
        pass: bool,
    }
    let mut cands: Vec<Cand> = Vec::new();
    while let Some(seed) = left.pop_first() {
        let mut comp = vec![seed];
        let mut k = 0;
        while k < comp.len() {
            let (x, y) = comp[k];
            k += 1;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if left.remove(&(x + dx, y + dy)) {
                        comp.push((x + dx, y + dy));
                    }
                }
            }
        }
        if comp.len() < 20 {
            if debug && comp.len() >= 8 {
                let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
                for &(x, y) in &comp {
                    x0 = x0.min(x); x1 = x1.max(x); y0 = y0.min(y); y1 = y1.max(y);
                }
                eprintln!("[blob-debug] frame={frame} small comp n={} bbox=({x0},{y0})-({x1},{y1})", comp.len());
            }
            continue;
        }
        let (center, axis, lo, hi, len, aspect) = comp_axis(&comp);
        let pass = comp.len() >= min_len as usize && len >= min_len && aspect >= min_aspect;
        if debug {
            let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
            for &(x, y) in &comp {
                x0 = x0.min(x); x1 = x1.max(x); y0 = y0.min(y); y1 = y1.max(y);
            }
            eprintln!(
                "[blob-debug] frame={frame} comp n={} len={:.0} aspect={:.1} bbox=({x0},{y0})-({x1},{y1}) pass={}",
                comp.len(), len, aspect, pass
            );
        }
        // 碎片池门槛: 细长但未过 blob 门 (过门块也入池, 可与碎片合并延长)
        if pass || (bridge && len >= 15.0 && aspect >= 3.0) {
            cands.push(Cand { comp, center, axis, lo, hi, len, pass });
        }
    }
    // B: 共线碎片桥接 (并查集)。只合并至少一块未过门的组合,
    // 两块都过门时 merge_segments 已在轨迹层合并, 不重复处理。
    let mut parent: Vec<usize> = (0..cands.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    if bridge {
        for i in 0..cands.len() {
            for j in i + 1..cands.len() {
                let (a, b) = (&cands[i], &cands[j]);
                if a.pass && b.pass {
                    continue;
                }
                // 主轴夹角 <=12°
                let cos = (a.axis.0 * b.axis.0 + a.axis.1 * b.axis.1).abs();
                if cos < 12f64.to_radians().cos() {
                    continue;
                }
                // 垂距: 两中心到对方主轴线均 <=6px
                let perp = |c: &Cand, p: (f64, f64)| {
                    let (dx, dy) = (p.0 - c.center.0, p.1 - c.center.1);
                    (-dx * c.axis.1 + dy * c.axis.0).abs()
                };
                if perp(a, b.center) > 6.0 || perp(b, a.center) > 6.0 {
                    continue;
                }
                // 轴向断口 <=16px (投影到 a 轴, 含中心偏移)
                let proj = |c: &Cand, p: (f64, f64)| {
                    (p.0 - c.center.0) * c.axis.0 + (p.1 - c.center.1) * c.axis.1
                };
                let bc = proj(a, b.center);
                let (blo, bhi) = if bc + b.lo <= bc + b.hi {
                    (bc + b.lo, bc + b.hi)
                } else {
                    (bc + b.hi, bc + b.lo)
                };
                let gap = (blo - a.hi).max(a.lo - bhi);
                if gap > 16.0 {
                    continue;
                }
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj {
                    parent[ri] = rj;
                    if debug {
                        eprintln!(
                            "[blob-debug] frame={frame} bridge merge len={:.0}+{:.0} gap={:.0}",
                            a.len, b.len, gap
                        );
                    }
                }
            }
        }
    }
    let mut groups: std::collections::BTreeMap<usize, Vec<(i32, i32)>> = Default::default();
    for (i, c) in cands.into_iter().enumerate() {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().extend(c.comp);
    }
    let mut out = Vec::new();
    for (_, comp) in groups {
        let (center, axis, lo, hi, len, aspect) = comp_axis(&comp);
        if comp.len() >= min_len as usize && len >= min_len && aspect >= min_aspect {
            let at = |t: f64| ((center.0 + t * axis.0) as f32, (center.1 + t * axis.1) as f32);
            out.push((at(lo), at(hi)));
        }
    }
    out
}

fn near_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let (ux, uy) = (dx / len, dy / len);
    let t = (p.0 - a.0) * ux + (p.1 - a.1) * uy;
    let d = (-(p.0 - a.0) * uy + (p.1 - a.1) * ux).abs();
    d <= CORRIDOR && t >= -END_EXTEND && t <= len + END_EXTEND
}

/// 只保留落在轨迹走廊内 (且取最大值的帧与轨迹一致) 的注入像素, 其余还原为融合前的值。
#[allow(clippy::too_many_arguments)]
pub fn keep_trails(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_before: [i32; 3],
    p_mask: i32,
    p_weak: i32,
    p_arg: i32,
    w: i32,
    h: i32,
    min_len: f32,
) -> LRes<Kept> {
    const BAND: i32 = 128;
    let cap = (BAND * w) as usize;
    let mut m = vec![0u8; cap];
    let mut wk = vec![0u8; cap];
    let mut ag = vec![0u16; cap];
    let mut by_frame: Vec<Vec<(i32, i32)>> = Vec::new();
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        st.read_band_b(p_mask, y0, &mut m[..n], rows).map_err(|e| e.to_string())?;
        st.read_band_b(p_weak, y0, &mut wk[..n], rows).map_err(|e| e.to_string())?;
        st.read_band_h(p_arg, y0, &mut ag[..n], rows).map_err(|e| e.to_string())?;
        for j in 0..n {
            let (x, y) = ((j as i32) % w, y0 + (j as i32) / w);
            let inside = x >= EDGE_BAND && y >= EDGE_BAND && x < w - EDGE_BAND && y < h - EDGE_BAND;
            if inside && (m[j] != 0 || wk[j] != 0) {
                let fi = ag[j] as usize;
                if fi >= by_frame.len() { by_frame.resize_with(fi + 1, Vec::new); }
                by_frame[fi].push((x, y));
            }
        }
    }
    let mut segs: Vec<Vec<((f32, f32), (f32, f32))>> = vec![Vec::new(); by_frame.len()];
    let mut list: Vec<Trail> = Vec::new();
    // 帧序 -> 该帧轨迹在 list 中的下标
    let mut of_frame: Vec<Vec<usize>> = vec![Vec::new(); by_frame.len()];
    for (f, pts) in by_frame.iter().enumerate() {
        for l in lines_in_frame(f as u16, pts, w, h, min_len) {
            if l.density >= TRAIL_DENSITY {
                segs[f].push((l.p0, l.p1));
            }
        }
        segs[f].extend(blob_segments(f, pts));
        for t in merge_segments(f as u16, &segs[f]) {
            of_frame[f].push(list.len());
            list.push(t);
        }
    }
    let mut kept = Kept { list, main_px: 0, weak_px: 0 };
    let mut img = vec![0f32; cap];
    let mut old = vec![0f32; cap];
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        st.read_band_b(p_mask, y0, &mut m[..n], rows).map_err(|e| e.to_string())?;
        st.read_band_b(p_weak, y0, &mut wk[..n], rows).map_err(|e| e.to_string())?;
        st.read_band_h(p_arg, y0, &mut ag[..n], rows).map_err(|e| e.to_string())?;
        let mut revert = vec![false; n];
        for j in 0..n {
            if m[j] == 0 && wk[j] == 0 {
                continue;
            }
            let p = ((j as i32 % w) as f32, (y0 + j as i32 / w) as f32);
            let hit = of_frame.get(ag[j] as usize).map_or(&[][..], |v| &v[..])
                .iter()
                .copied()
                .find(|&k| near_segment(p, kept.list[k].p0, kept.list[k].p1));
            if let Some(k) = hit {
                kept.list[k].px.push(((y0 + j as i32 / w) * w + j as i32 % w) as u32);
                kept.main_px += (m[j] != 0) as i32;
                kept.weak_px += (wk[j] != 0) as i32;
            } else {
                revert[j] = true;
                m[j] = 0;
                wk[j] = 0;
            }
        }
        for c in 0..3 {
            st.read_band_f(p_img[c], y0, &mut img[..n], rows).map_err(|e| e.to_string())?;
            st.read_band_f(p_before[c], y0, &mut old[..n], rows).map_err(|e| e.to_string())?;
            for j in 0..n {
                if revert[j] {
                    img[j] = old[j];
                }
            }
            st.write_band_f(p_img[c], y0, &img[..n], rows).map_err(|e| e.to_string())?;
        }
        st.write_band_b(p_mask, y0, &m[..n], rows).map_err(|e| e.to_string())?;
        st.write_band_b(p_weak, y0, &wk[..n], rows).map_err(|e| e.to_string())?;
    }
    // 太碎的检出不进清单 (像素仍保留)
    kept.list.retain(|t| !t.px.is_empty());
    Ok(kept)
}

/// 沿轨迹方向回填缺口: 星点否决圆盘 / 热像素否决会把迹打断。走廊内的
/// 未注入像素, 若沿轨迹方向两侧 GAP_FILL 内都有本迹像素, 按距离插值
/// (只提亮)。频闪轨迹的暗隙是真实的, 不填。返回回填像素数。
const GAP_FILL: i32 = 24;

pub fn fill_trail_gaps(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_mask: i32,
    trails: &mut [Trail],
    w: i32,
    h: i32,
) -> LRes<i32> {
    let mut row = vec![0f32; w as usize];
    let mut mk = vec![0u8; w as usize];
    let mut total = 0;
    for t in trails.iter_mut() {
        if t.why == "频闪虚线" {
            continue;
        }
        let ax = t.axis();
        let ((ox, oy), (ux, uy)) = ax;
        let have: std::collections::HashSet<u32> = t.px.iter().copied().collect();
        let at = |x: f32, y: f32| -> Option<u32> {
            let (xi, yi) = (x.round() as i32, y.round() as i32);
            (xi >= 0 && yi >= 0 && xi < w && yi < h).then(|| (yi * w + xi) as u32)
        };
        let mut cand: Vec<u32> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let len = t.len();
        let mut s = -END_EXTEND;
        while s <= len + END_EXTEND {
            let mut o = -CORRIDOR;
            while o <= CORRIDOR {
                if let Some(i) = at(ox + s * ux - o * uy, oy + s * uy + o * ux) {
                    if !have.contains(&i) && seen.insert(i) {
                        cand.push(i);
                    }
                }
                o += 0.7;
            }
            s += 0.7;
        }
        // (像素, 两侧邻居及权重)
        let mut plan: Vec<(u32, u32, u32, f32)> = Vec::new();
        for &i in &cand {
            let (x, y) = ((i % w as u32) as f32, (i / w as u32) as f32);
            let find = |sg: f32| {
                (1..=GAP_FILL).find_map(|k| {
                    at(x + sg * k as f32 * ux, y + sg * k as f32 * uy)
                        .filter(|q| have.contains(q))
                        .map(|q| (q, k))
                })
            };
            if let (Some((a, ka)), Some((b, kb))) = (find(-1.0), find(1.0)) {
                plan.push((i, a, b, ka as f32 / (ka + kb) as f32));
            }
        }
        if plan.is_empty() {
            continue;
        }
        let mut need: std::collections::BTreeMap<u32, [f32; 3]> = std::collections::BTreeMap::new();
        for &(i, a, b, _) in &plan {
            for q in [i, a, b] {
                need.insert(q, [0.0; 3]);
            }
        }
        for c in 0..3 {
            let mut cur = -1i32;
            for (&i, v) in need.iter_mut() {
                let y = (i / w as u32) as i32;
                if y != cur {
                    st.read_band_f(p_img[c], y, &mut row, 1).map_err(|e| e.to_string())?;
                    cur = y;
                }
                v[c] = row[(i % w as u32) as usize];
            }
        }
        let mut fills: Vec<(u32, [f32; 3], [f32; 3])> = Vec::new();
        for &(i, a, b, f) in &plan {
            let (va, vb, old) = (need[&a], need[&b], need[&i]);
            let v: [f32; 3] = std::array::from_fn(|c| va[c] + (vb[c] - va[c]) * f);
            if v[1] > old[1] {
                let new: [f32; 3] = std::array::from_fn(|c| v[c].max(old[c]));
                fills.push((i, new, old));
            }
        }
        fills.sort_by_key(|f| f.0);
        let mut k = 0;
        while k < fills.len() {
            let y = (fills[k].0 / w as u32) as i32;
            let mut e = k;
            while e < fills.len() && (fills[e].0 / w as u32) as i32 == y {
                e += 1;
            }
            for c in 0..3 {
                st.read_band_f(p_img[c], y, &mut row, 1).map_err(|e| e.to_string())?;
                for f in &fills[k..e] {
                    row[(f.0 % w as u32) as usize] = f.1[c];
                }
                st.write_band_f(p_img[c], y, &row, 1).map_err(|e| e.to_string())?;
            }
            st.read_band_b(p_mask, y, &mut mk, 1).map_err(|e| e.to_string())?;
            for f in &fills[k..e] {
                mk[(f.0 % w as u32) as usize] = 1;
            }
            st.write_band_b(p_mask, y, &mk, 1).map_err(|e| e.to_string())?;
            k = e;
        }
        total += fills.len() as i32;
        t.px.extend(fills.iter().map(|f| f.0));
    }
    Ok(total)
}

/// 记录每条轨迹各像素的 "融合后 - 融合前" 线性增量, 供事后去除。
pub fn record_delta(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_before: [i32; 3],
    trails: &mut [Trail],
    w: i32,
) -> LRes<()> {
    let mut a = vec![0f32; w as usize];
    let mut b = vec![0f32; w as usize];
    for t in trails.iter_mut() {
        t.px.sort_unstable();
        t.px.dedup();
        t.delta = vec![[0.0; 3]; t.px.len()];
        for c in 0..3 {
            let mut cur = -1i32;
            for (k, &i) in t.px.iter().enumerate() {
                let y = (i / w as u32) as i32;
                if y != cur {
                    st.read_band_f(p_img[c], y, &mut a, 1).map_err(|e| e.to_string())?;
                    st.read_band_f(p_before[c], y, &mut b, 1).map_err(|e| e.to_string())?;
                    cur = y;
                }
                let x = (i % w as u32) as usize;
                t.delta[k][c] = a[x] - b[x];
            }
        }
    }
    Ok(())
}

/// 记录轨迹覆盖范围与融合前的值, 供事后去除时重建背景和星点。
pub fn record_before(
    st: &mut BandStore,
    p_before: [i32; 3],
    trails: &mut [Trail],
    w: i32,
    h: i32,
) -> LRes<()> {
    let mut row = vec![0f32; w as usize];
    for t in trails.iter_mut() {
        let mut set = std::collections::BTreeSet::new();
        for &i in &t.px {
            let (x, y) = ((i % w as u32) as i32, (i / w as u32) as i32);
            for yy in (y - 5).max(0)..(y + 6).min(h) {
                for xx in (x - 5).max(0)..(x + 6).min(w) {
                    set.insert((yy * w + xx) as u32);
                }
            }
        }
        t.cov = set.into_iter().collect();
        t.before = vec![[0.0; 3]; t.cov.len()];
        for c in 0..3 {
            let mut cur = -1i32;
            for (k, &i) in t.cov.iter().enumerate() {
                let y = (i / w as u32) as i32;
                if y != cur {
                    st.read_band_f(p_before[c], y, &mut row, 1).map_err(|e| e.to_string())?;
                    cur = y;
                }
                t.before[k][c] = row[(i % w as u32) as usize];
            }
        }
    }
    Ok(())
}

/// 摘要文案 (无命中时给一行"未发现", 说明已检查过)。
pub fn report(hits: &[LineHit], min_len: f32, edge: i64) -> String {
    let edge_note = format!(
        "  [诊断] 四周 {} px 边缘带内的注入像素: {} px (不计入直线检查)\n",
        EDGE_BAND, edge
    );
    if hits.is_empty() {
        return format!(
            "  [诊断] 直线轨迹检查: 注入像素中未发现长于 {:.0} px 的近直线 (卫星/飞机轨迹)\n{}",
            min_len, edge_note
        );
    }
    let mut s = edge_note;
    s.push_str(&format!(
        "  [诊断] 直线轨迹候选 (注入像素中长于 {:.0} px 的近直线, 仅报告不改图, 共 {} 条):\n",
        min_len,
        hits.len()
    ));
    for h in hits.iter().take(12) {
        s.push_str(&format!(
            "    帧序 {} · 长 {:.0} px · 角度 {:.0}° · 命中 {} · 密度 {:.2}/px · ({:.0},{:.0})→({:.0},{:.0})\n",
            h.frame, h.len, h.angle_deg, h.hits, h.density, h.p0.0, h.p0.1, h.p1.0, h.p1.1
        ));
    }
    s
}


/// 流星加强 (副本, 默认关): 只作用可信轨迹。共享置信 =
/// 0.35*SNR分 + 0.35*长度分 + 0.30*孤立度分; 硬门: 非craft、
/// 长>=90px、峰值SNR(p90增量亮度/noise_sig)>=6、置信>=0.60、
/// 像素密度 px/len<=6。孤立度: 与任一轨迹(含判定craft, 故须在
/// revert 前规划)共线接续式相邻(df<=4/夹角<=3.5°/垂距<=45/
/// gap<800)=0; 近平行(垂距<70,df<=1)=0.3; 否则1。镇安保留段
/// 多为<90px或共线双段, 由此零误加强 (实测见报告)。
/// 分档增益按SNR: 弱(<15)2.8x / 中(<40)2.0x / 强1.5x。
/// level: 0关(默认) 1仅弱档 2全档。增量按源delta三通道等比
/// 缩放 (源增量颜色, 不硬染), 羽化=沿轨两端10% smoothstep *
/// 增量相对p90的smoothstep, 结果钳<=1.0。静态图(p_img)与视频
/// (trail_patch的keep侧+delta)共用同一增量, 一处加强两处一致。
pub struct EnhanceDiag {
    pub requested: i32,
    pub planned: usize,
    pub weak: usize,
    pub mid: usize,
    pub strong: usize,
    pub below_gate: usize,
    pub craft_skipped: usize,
    pub applied_px: usize,
    pub capped_px: usize,
    pub conf_min: f32,
    pub conf_max: f32,
}
impl EnhanceDiag {
    pub fn summary_line(&self) -> String {
        let eff = if self.requested == 0 { "off(默认关)".to_string() }
            else if self.planned == 0 { format!("level{}无可信轨迹未加强", self.requested) }
            else { format!("level{}已加强{}条", self.requested, self.planned) };
        format!("流星加强: requested=meteor_enhance={} effective={}; 增益分布 弱2.8x:{}条 中2.0x:{}条 强1.5x:{}条; 门下未加强{}条 craft跳过{}条; 置信范围{:.2}-{:.2}; 加强像素{} 钳顶{}\n",
            self.requested, eff, self.weak, self.mid, self.strong,
            self.below_gate, self.craft_skipped, self.conf_min, self.conf_max,
            self.applied_px, self.capped_px)
    }
}
pub fn trail_snr(t: &Trail, noise_sig: f32) -> f32 {
    if t.delta.is_empty() || noise_sig <= 0.0 { return 0.0; }
    let mut lum: Vec<f32> = t.delta.iter()
        .map(|d| (0.299 * d[0] + 0.587 * d[1] + 0.114 * d[2]).max(0.0)).collect();
    lum.sort_by(|a, b| a.total_cmp(b));
    lum[(lum.len() as f32 * 0.9) as usize] / noise_sig
}
fn isolation(trails: &[Trail], i: usize) -> f32 {
    let a = &trails[i];
    let mut iso = 1.0f32;
    for (j, b) in trails.iter().enumerate() {
        if i == j { continue; }
        let df = (a.frame as i32 - b.frame as i32).abs();
        if df <= 4 && collinear(a, b, 3.5, 45.0) && axial_gap(a, b) < 800.0 && axial_gap(b, a) < 800.0 {
            return 0.0;
        }
        if df <= 1 && collinear(a, b, 3.5, 70.0) { iso = iso.min(0.3); }
    }
    iso
}
pub fn trail_confidence(trails: &[Trail], i: usize, noise_sig: f32) -> (f32, f32) {
    let t = &trails[i];
    let snr = trail_snr(t, noise_sig);
    let snr_s = if snr > 4.0 { ((snr / 4.0).log2() / 3.0).clamp(0.0, 1.0) } else { 0.0 };
    let len_s = ((t.len() - 40.0) / 160.0).clamp(0.0, 1.0);
    (0.35 * snr_s + 0.35 * len_s + 0.30 * isolation(trails, i), snr)
}
/// 在 revert_craft 前规划 (孤立度需含craft邻居); 返回每条增益
/// (1.0=不加强) 与 diag。level 0 时全 1.0 且不改任何像素。
pub fn plan_enhance(trails: &[Trail], noise_sig: f32, level: i32) -> (Vec<f32>, EnhanceDiag) {
    let mut gains = vec![1.0f32; trails.len()];
    let mut d = EnhanceDiag { requested: level, planned: 0, weak: 0, mid: 0, strong: 0,
        below_gate: 0, craft_skipped: 0, applied_px: 0, capped_px: 0,
        conf_min: 1.0, conf_max: 0.0 };
    if level == 0 { d.conf_min = 0.0; return (gains, d); }
    for i in 0..trails.len() {
        let t = &trails[i];
        if t.craft { d.craft_skipped += 1; continue; }
        let (conf, snr) = trail_confidence(trails, i, noise_sig);
        let density = t.px.len() as f32 / t.len().max(1.0);
        if conf < 0.60 || snr < 6.0 || t.len() < 90.0 || density > 6.0 {
            d.below_gate += 1; continue;
        }
        let (gain, tier) = if snr < 15.0 { (2.8, 0) } else if snr < 40.0 { (2.0, 1) } else { (1.5, 2) };
        if level == 1 && tier != 0 { d.below_gate += 1; continue; }
        gains[i] = gain; d.planned += 1;
        match tier { 0 => d.weak += 1, 1 => d.mid += 1, _ => d.strong += 1 }
        d.conf_min = d.conf_min.min(conf); d.conf_max = d.conf_max.max(conf);
    }
    if d.planned == 0 { d.conf_min = 0.0; }
    (gains, d)
}
fn smoothstep(x: f32) -> f32 { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) }
/// 把规划增益作用到 p_img 并同步 t.delta (视频补丁共用)。
/// gains 与 trails 下标对齐须在 revert 后按保留顺序传入。
pub fn apply_enhance(st: &mut BandStore, p_img: [i32; 3], trails: &mut [Trail],
                     gains: &[f32], w: i32, diag: &mut EnhanceDiag) -> LRes<()> {
    let mut row = vec![0f32; w as usize];
    for (t, &gain) in trails.iter_mut().zip(gains) {
        if gain <= 1.0 || t.px.is_empty() || t.delta.len() != t.px.len() { continue; }
        let ax = t.axis(); let len = t.len().max(1.0);
        let mut lum: Vec<f32> = t.delta.iter()
            .map(|d| (0.299 * d[0] + 0.587 * d[1] + 0.114 * d[2]).max(0.0)).collect();
        lum.sort_by(|a, b| a.total_cmp(b));
        let p90 = lum[(lum.len() as f32 * 0.9) as usize].max(1e-9);
        // (idx, 每通道增量, 羽化)
        let mut adds: Vec<(u32, [f32; 3], f32)> = Vec::with_capacity(t.px.len());
        for (k, &idx) in t.px.iter().enumerate() {
            let p = ((idx % w as u32) as f32, (idx / w as u32) as f32);
            let tt = project(ax, p).0 / len;
            let end_f = smoothstep(tt.min(1.0 - tt) / 0.1);
            let l = (0.299 * t.delta[k][0] + 0.587 * t.delta[k][1] + 0.114 * t.delta[k][2]).max(0.0);
            let feather = end_f * smoothstep(l / (0.3 * p90));
            if feather <= 0.0 { continue; }
            let f = (gain - 1.0) * feather;
            adds.push((idx, [t.delta[k][0] * f, t.delta[k][1] * f, t.delta[k][2] * f], feather));
            for c in 0..3 { t.delta[k][c] *= 1.0 + f; }
        }
        adds.sort_by_key(|a| a.0);
        let mut k = 0;
        while k < adds.len() {
            let y = (adds[k].0 / w as u32) as i32;
            let mut e = k;
            while e < adds.len() && (adds[e].0 / w as u32) as i32 == y { e += 1; }
            for c in 0..3 {
                st.read_band_f(p_img[c], y, &mut row, 1).map_err(|e| e.to_string())?;
                for a in &adds[k..e] {
                    let x = (a.0 % w as u32) as usize;
                    let v = row[x] + a.1[c];
                    if v > 1.0 { diag.capped_px += 1; }
                    row[x] = v.min(1.0);
                }
                st.write_band_f(p_img[c], y, &row, 1).map_err(|e| e.to_string())?;
            }
            diag.applied_px += e - k;
            k = e;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{F32, U8};

    fn mk_trail(bright_at_p1: bool, flat: bool) -> Trail {
        let w = 400i32;
        let mut px = Vec::new();
        let mut delta = Vec::new();
        for x in 50..350 {
            px.push((100 * w + x) as u32);
            let t = (x - 50) as f32 / 300.0;
            let v = if flat { 0.1 } else if bright_at_p1 { 0.02 + 0.2 * t } else { 0.22 - 0.2 * t };
            delta.push([v, v, v]);
        }
        Trail { frame: 3, p0: (50.0, 100.0), p1: (350.0, 100.0),
            craft: false, why: "", px, delta, cov: Vec::new(), before: Vec::new() }
    }

    #[test]
    fn head_direction_bright_end_and_unknown() {
        assert_eq!(head_direction(&mk_trail(true, false), 400, 300).0, 1);
        assert_eq!(head_direction(&mk_trail(false, false), 400, 300).0, 0);
        assert_eq!(head_direction(&mk_trail(true, true), 400, 300).0, -1);
        let mut few = mk_trail(true, false);
        few.px.truncate(10); few.delta.truncate(10);
        assert_eq!(head_direction(&few, 400, 300).0, -1);
    }

    fn lcg(seed: &mut u64) -> u32 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*seed >> 33) as u32
    }

    fn trail(frame: u16, p0: (f32, f32), p1: (f32, f32)) -> Trail {
        Trail { frame, p0, p1, craft: false, why: "", px: Vec::new(), delta: Vec::new(), cov: Vec::new(), before: Vec::new() }
    }

    #[test]
    fn fills_gaps_along_a_thin_trail_and_records_delta() {
        let (w, h) = (200i32, 60i32);
        let n = (w * h) as usize;
        let dir = std::env::temp_dir().join(format!("sf_gap_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut st = BandStore::new(&dir, "t", w, h).unwrap();
        let before = vec![0.1f32; n];
        let mut img = before.clone();
        let mut mask = vec![0u8; n];
        let mut t = trail(1, (10.0, 30.0), (180.0, 30.0));
        for y in 29..32 {
            for x in 10..=180 {
                if (90..104).contains(&x) {
                    continue; // 星点否决圆盘挖出的 14px 缺口
                }
                let i = (y * w + x) as usize;
                img[i] = 0.9;
                mask[i] = 1;
                t.px.push(i as u32);
            }
        }
        let p_img = [st.alloc(F32).unwrap(), st.alloc(F32).unwrap(), st.alloc(F32).unwrap()];
        let p_before = [st.alloc(F32).unwrap(), st.alloc(F32).unwrap(), st.alloc(F32).unwrap()];
        for c in 0..3 {
            st.write_band_f(p_img[c], 0, &img, h).unwrap();
            st.write_band_f(p_before[c], 0, &before, h).unwrap();
        }
        let pm = st.alloc_zeroed(U8).unwrap();
        st.write_band_b(pm, 0, &mask, h).unwrap();
        let mut list = vec![t];
        assert_eq!(fill_trail_gaps(&mut st, p_img, pm, &mut list, w, h).unwrap(), 3 * 14);
        record_delta(&mut st, p_img, p_before, &mut list, w).unwrap();
        assert_eq!(list[0].px.len(), 3 * 171);
        assert!(list[0].delta.iter().all(|d| (d[0] - 0.8).abs() < 1e-6));
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classifies_craft_by_continuation_and_strobe_but_not_single_meteor() {
        let w = 2000i32;
        let fill = |t: &mut Trail, on: &dyn Fn(i32) -> bool| {
            for x in t.p0.0 as i32..=t.p1.0 as i32 {
                if on(x) {
                    t.px.push((t.p0.1 as i32 * w + x) as u32);
                    t.delta.push([0.5; 3]);
                }
            }
        };
        let mut meteor = trail(3, (100.0, 100.0), (600.0, 100.0));
        fill(&mut meteor, &|_| true);
        let mut sat_a = trail(5, (100.0, 500.0), (400.0, 500.0));
        fill(&mut sat_a, &|_| true);
        let mut sat_b = trail(6, (450.0, 500.0), (800.0, 500.0));
        fill(&mut sat_b, &|_| true);
        let mut plane = trail(8, (100.0, 900.0), (700.0, 900.0));
        fill(&mut plane, &|x| x % 30 < 6);
        let mut list = vec![meteor, sat_a, sat_b, plane];
        classify(&mut list, w);
        assert!(!list[0].craft);
        assert_eq!((list[1].why, list[2].why), ("跨帧接续", "跨帧接续"));
        assert_eq!(list[3].why, "频闪虚线");
    }

    #[test]
    fn strobe_red_green_dashed_long_trail_is_craft() {
        // v68.34 镇安帧69 型: 长 338px 红/绿交替虚线 (亮段 8px
        // 暗隙 10px, 间隔略不规则), 旧 G 剖面漏判。
        let w = 2250;
        let mut t = trail(69, (358.0, 1831.0), (695.0, 1854.0));
        for k in 0..338i32 {
            if k % 18 < 8 {
                let x = 358 + k;
                let y = 1831 + (k as f32 * 23.0 / 337.0).round() as i32;
                t.px.push((y * w + x) as u32);
                // 红段 G 低、绿段 R 低, 交替
                t.delta.push(if (k / 18) % 2 == 0 { [0.4, 0.05, 0.05] } else { [0.05, 0.4, 0.05] });
            }
        }
        assert!(is_strobe(&t, w));
        // 同长连续流星不误判
        let mut m = trail(3, (100.0, 100.0), (438.0, 123.0));
        for k in 0..338i32 {
            m.px.push(((100 + k / 15) * w + 100 + k) as u32);
            m.delta.push([0.3, 0.35, 0.2]);
        }
        assert!(!is_strobe(&m, w));
    }

    #[test]
    fn classifies_plane_segments_with_slight_bend() {
        // 镇安 TIMEBURST33-36 飞机四段 (对齐坐标, 摘要直线候选):
        // 相邻段垂距 28-39px, 旧 20px 门漏判首段为流星。
        let mut list = vec![
            trail(31, (2108.0, 941.0), (1664.0, 1167.0)),
            trail(32, (1524.0, 1224.0), (1051.0, 1435.0)),
            trail(33, (916.0, 1482.0), (499.0, 1651.0)),
            trail(34, (459.0, 1666.0), (147.0, 1805.0)),
        ];
        classify(&mut list, 2250);
        assert!(list.iter().all(|t| t.craft), "{:?}", list.iter().map(|t| t.craft).collect::<Vec<_>>());
    }

    #[test]
    fn craft_guard_pair_needs_high_speed_small_gap() {
        // 高速小隙双段 (中心位移 350, df1, gap50): 判 craft
        let mut hi = vec![trail(2, (200.0, 300.0), (500.0, 300.0)),
                          trail(3, (550.0, 300.0), (850.0, 300.0))];
        let d = classify_with_diag(&mut hi, 2400);
        assert!(hi.iter().all(|t| t.craft));
        assert_eq!((d.pair_judged, d.chain_judged), (2, 0));
        assert_eq!((d.direction_unknown_judged_pairs,
                    d.direction_unknown_unjudged_components), (1, 0));
        // SF_KEEP_CRAFT 口径: 未删除不得报剔除/removed
        let keep_line = d.summary_line(true, 0);
        assert!(keep_line.contains("未删除") && !keep_line.contains("剔除"), "{}", keep_line);
        let del_line = d.summary_line(false, 2);
        assert!(del_line.contains("实际删除2/判定2条"), "{}", del_line);
        // 低速双段 (位移 350, df4, 速度 87.5, gap150): 不判
        let mut lo = vec![trail(2, (250.0, 300.0), (450.0, 300.0)),
                          trail(6, (600.0, 300.0), (800.0, 300.0))];
        let d = classify_with_diag(&mut lo, 2400);
        assert!(lo.iter().all(|t| !t.craft));
        // 漏检双段 diag: 速度 87.5<300 且 gap150>=100, 两原因重叠计数
        assert_eq!(d.pair_missed_retained_pairs, 1);
        assert_eq!((d.pair_missed_speed_below_pairs,
                    d.pair_missed_gap_at_or_above_pairs), (1, 1));
        assert!((d.pair_missed_speed_median - 87.5).abs() < 1.0);
        assert_eq!(d.pair_missed_speed_buckets, [1, 0, 0]);
        assert_eq!(d.direction_unknown_judged_pairs, 0);
        // 大隙双段 (gap300>=200): 无候选边, 不判
        let mut far = vec![trail(2, (200.0, 300.0), (500.0, 300.0)),
                           trail(3, (800.0, 300.0), (1100.0, 300.0))];
        let d = classify_with_diag(&mut far, 2400);
        assert!(far.iter().all(|t| !t.craft));
        assert_eq!(d.candidate_edges, 0);
    }

    #[test]
    fn craft_guard_chain3_monotonic_and_reverse() {
        // 三段单调推进 (步进 370, gap100): 全判
        let mut fwd: Vec<Trail> = (0..3).map(|k| {
            let cx = 400.0 + 370.0 * k as f32;
            trail(2 + k as u16, (cx - 135.0, 600.0), (cx + 135.0, 600.0))
        }).collect();
        let d = classify_with_diag(&mut fwd, 2400);
        assert!(fwd.iter().all(|t| t.craft));
        assert_eq!(d.chain_judged, 3);
        // 反序: 第三段回到第一段位置, 方向不明保守整链不判
        let mut rev = vec![trail(2, (265.0, 500.0), (535.0, 500.0)),
                           trail(3, (635.0, 500.0), (905.0, 500.0)),
                           trail(4, (265.0, 500.0), (535.0, 500.0))];
        let d = classify_with_diag(&mut rev, 2400);
        assert!(rev.iter().all(|t| !t.craft), "{:?}", rev.iter().map(|t| t.craft).collect::<Vec<_>>());
        assert!(d.direction_unknown_unjudged_components >= 1);
        assert_eq!(d.direction_unknown_judged_pairs, 0);
        // 链内反序尾段排除, 前三段单调仍判
        let mut tail: Vec<Trail> = (0..3).map(|k| {
            let cx = 400.0 + 370.0 * k as f32;
            trail(2 + k as u16, (cx - 135.0, 600.0), (cx + 135.0, 600.0))
        }).collect();
        tail.push(trail(5, (265.0, 600.0), (535.0, 600.0)));
        classify(&mut tail, 2400);
        assert!(tail[..3].iter().all(|t| t.craft) && !tail[3].craft);
    }

    #[test]
    fn craft_guard_skips_outlier_first_point() {
        // 投影 1000,0,370,740: 离群首点不得锚死贪心, 真链 0,370,740 全判
        let centers = [1000.0f32, 0.0, 370.0, 740.0];
        let mut list: Vec<Trail> = centers.iter().enumerate().map(|(k, &cx)| {
            trail(2 + k as u16, (cx - 135.0, 600.0), (cx + 135.0, 600.0))
        }).collect();
        let d = classify_with_diag(&mut list, 2400);
        assert!(!list[0].craft, "离群首点不判");
        assert!(list[1..].iter().all(|t| t.craft), "{:?}",
                list.iter().map(|t| t.craft).collect::<Vec<_>>());
        assert_eq!(d.chain_judged, 3);
        assert_eq!(d.direction_unknown_unjudged_components, 0);
    }

    #[test]
    fn finds_long_diagonal_line_among_noise() {
        let (w, h) = (3072, 4096);
        let mut seed = 7u64;
        let mut pts: Vec<(i32, i32)> = Vec::new();
        // 噪声散点
        for _ in 0..3000 {
            pts.push(((lcg(&mut seed) % w as u32) as i32, (lcg(&mut seed) % h as u32) as i32));
        }
        // 一条 ~900 px 长的斜线 (步长 2 px, 约 60% 命中)
        let (x0, y0, dx, dy) = (500f32, 600f32, 0.8f32, 0.6f32);
        for i in 0..450 {
            if lcg(&mut seed) % 10 < 6 {
                let t = i as f32 * 2.0;
                pts.push(((x0 + dx * t) as i32, (y0 + dy * t) as i32));
            }
        }
        let hits = lines_in_frame(5, &pts, w, h, 300.0);
        assert!(!hits.is_empty(), "未找到直线");
        let l = &hits[0];
        assert!((l.len - 900.0).abs() < 60.0, "长度 {}", l.len);
        assert_eq!(l.frame, 5);
    }

    #[test]
    fn short_segment_and_pure_noise_not_reported() {
        let (w, h) = (3072, 4096);
        let mut seed = 11u64;
        let mut pts: Vec<(i32, i32)> = Vec::new();
        for _ in 0..4000 {
            pts.push(((lcg(&mut seed) % w as u32) as i32, (lcg(&mut seed) % h as u32) as i32));
        }
        assert!(lines_in_frame(1, &pts, w, h, 300.0).is_empty());
        // 80 px 短线
        for i in 0..40 {
            pts.push((1000 + i * 2, 1000 + i));
        }
        assert!(lines_in_frame(1, &pts, w, h, 300.0).is_empty());
    }

    #[test]
    fn report_text_has_expected_fields() {
        let h = LineHit { frame: 3, len: 812.0, angle_deg: 37.0, hits: 300, density: 0.37, p0: (1.0, 2.0), p1: (3.0, 4.0) };
        let t = report(&[h], 300.0, 1234);
        assert!(t.contains("帧序 3") && t.contains("812"));
        assert!(report(&[], 300.0, 0).contains("未发现"));
    }

    #[test]
    fn keeps_short_streak_but_not_dots_or_blobs() {
        let mut pts: Vec<(i32, i32)> = Vec::new();
        for x in 0..100 {
            for y in 0..4 {
                pts.push((200 + x, 300 + x / 3 + y));
            }
        }
        for y in 0..12 {
            for x in 0..12 {
                pts.push((600 + x, 600 + y));
            }
        }
        for i in 0..40 {
            pts.push((i * 17, i * 29 % 500));
        }
        let segs = blob_segments(0, &pts);
        assert_eq!(segs.len(), 1);
        assert!(near_segment((250.0, 318.0), segs[0].0, segs[0].1));
        assert!(!near_segment((605.0, 605.0), segs[0].0, segs[0].1));
    }

    #[test]
    fn blob_gate_a_and_bridge_b_rescue_fragmented_short_streak() {
        // 45px 细长迹 (宽 3): 旧门 len>=60 拒, A 门 len>=40 收。
        let mut pts: Vec<(i32, i32)> = Vec::new();
        for x in 0..45 {
            for y in 0..3 {
                pts.push((200 + x, 300 + x / 4 + y));
            }
        }
        assert!(blob_segments_with(0, &pts, 60.0, 6.0, false, false).is_empty());
        assert_eq!(blob_segments_with(0, &pts, 40.0, 4.5, false, false).len(), 1);
        // M4 型: 78px 迹中间约 5px 轴向断口碎成两块细长碎片,
        // 无桥接两块均不过旧门, B 共线桥接合并后过旧门;
        // 孤立散点不因桥接被保留。
        let mut frag: Vec<(i32, i32)> = Vec::new();
        for x in (0..36).chain(42..78) {
            for y in 0..3 {
                frag.push((200 + x, 300 + x / 4 + y));
            }
        }
        for i in 0..40 {
            frag.push((i * 17, 600 + i * 29 % 500));
        }
        assert!(blob_segments_with(0, &frag, 60.0, 6.0, false, false).is_empty());
        assert_eq!(blob_segments_with(0, &frag, 60.0, 6.0, true, false).len(), 1);
        // 非共线碎片不桥接: 第二段垂距 30px
        let mut off: Vec<(i32, i32)> = Vec::new();
        for x in 0..36 {
            for y in 0..3 {
                off.push((200 + x, 300 + x / 4 + y));
            }
        }
        for x in 42..78 {
            for y in 0..3 {
                off.push((200 + x, 330 + x / 4 + y));
            }
        }
        assert!(blob_segments_with(0, &off, 60.0, 6.0, true, false).is_empty());
    }

    #[test]
    fn scan_injection_lines_keeps_frame_index_above_255() {
        // p_arg U16: 第 300 帧的轨迹不再撞入 255 桶。
        let (w, h) = (400i32, 200i32);
        let n = (w * h) as usize;
        let dir = std::env::temp_dir().join(format!("sf_arg300_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut st = BandStore::new(&dir, "t", w, h).unwrap();
        let mut mask = vec![0u8; n];
        let mut arg = vec![0u16; n];
        for x in 50..350 {
            let i = (100 * w + x) as usize;
            mask[i] = 1;
            arg[i] = 300;
        }
        let pm = st.alloc_zeroed(U8).unwrap();
        let pa = st.alloc_zeroed(crate::store::U16).unwrap();
        st.write_band_b(pm, 0, &mask, h).unwrap();
        st.write_band_h(pa, 0, &arg, h).unwrap();
        let (hits, _) = scan_injection_lines(&mut st, pm, -1, pa, w, h, 100.0).unwrap();
        assert!(!hits.is_empty(), "应检出直线");
        assert!(hits.iter().all(|l| l.frame == 300), "frame={:?}", hits.iter().map(|l| l.frame).collect::<Vec<_>>());
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enhance_gate_tiers_and_craft_skip() {
        let mk = |frame: u16, x: f32, y: f32, len: f32, delta: f32, craft: bool| {
            let mut t = trail(frame, (x, y), (x + len, y));
            t.craft = craft;
            t.px = (0..len as u32).map(|k| (y as u32) * 2400 + x as u32 + k).collect();
            t.delta = vec![[delta; 3]; t.px.len()];
            t
        };
        // noise=0.002: delta .016->snr8 weak, .04->20 mid, .1->50 strong
        let list = vec![mk(0, 100.0, 100.0, 200.0, 0.016, false),
                        mk(5, 100.0, 500.0, 200.0, 0.04, false),
                        mk(10, 100.0, 900.0, 200.0, 0.1, false),
                        mk(2, 100.0, 1300.0, 200.0, 0.1, true),
                        mk(7, 1500.0, 1300.0, 60.0, 0.04, false)];
        let (g, d) = plan_enhance(&list, 0.002, 2);
        assert_eq!(g, vec![2.8, 2.0, 1.5, 1.0, 1.0]);
        assert_eq!((d.weak, d.mid, d.strong, d.craft_skipped), (1, 1, 1, 1));
        let (g1, d1) = plan_enhance(&list, 0.002, 1);
        assert_eq!(g1[0], 2.8); assert_eq!(g1[1], 1.0); assert_eq!(d1.planned, 1);
        let (g0, _) = plan_enhance(&list, 0.002, 0);
        assert!(g0.iter().all(|&v| v == 1.0));
        // 共线双段 (镇安慢速双段形态): 孤立度0 -> 门下
        let pair = vec![mk(0, 100.0, 100.0, 125.0, 0.1, false),
                        mk(1, 350.0, 100.0, 108.0, 0.1, false)];
        let (gp, dp) = plan_enhance(&pair, 0.002, 2);
        assert!(gp.iter().all(|&v| v == 1.0) && dp.planned == 0);
    }
}
