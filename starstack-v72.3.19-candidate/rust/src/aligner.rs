//! 星点对齐 — Java 版 StarAligner 的逐式移植
//! (FOCAS 三角形匹配 + 半径退火细化 + 二/三阶多项式门控采用)。
//! v3.0 新增 (修复 #4, 证据门控): 多项式之后的 4x4 局部残差校正场,
//! 仅在独立评估集上整体/环带/角框均不回退时才采用 (见 refine_from)。

use crate::detector::Star;
use std::collections::HashMap;

const TOL: f64 = 0.002;
const NOBJS: i32 = 40;
const MIN_MATCH: i32 = 6;
const MAX_MATCH: usize = 120;
const CLIP: f64 = 3.0;

#[derive(Debug, Clone, Copy)]
struct Triangle {
    s1: i32,
    s2: i32,
    s3: i32,
    x: f32,
    y: f32,
}

/// 4x4 局部残差校正场: 每格一个中位残差矢量 (参考坐标系, px)。
#[derive(Debug, Clone, Copy)]
pub struct CorrGrid {
    pub vx: [f64; 16],
    pub vy: [f64; 16],
}

impl CorrGrid {
    /// 双线性插值 (节点 = 格中心, 边缘外推钳制)。
    pub fn sample(&self, x: f64, y: f64, w: i32, h: i32) -> (f64, f64) {
        let cw = (w as f64) / 4.0;
        let ch = (h as f64) / 4.0;
        let fx = ((x / cw) - 0.5).clamp(0.0, 3.0);
        let fy = ((y / ch) - 0.5).clamp(0.0, 3.0);
        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(3);
        let y1 = (y0 + 1).min(3);
        let tx = fx - (x0 as f64);
        let ty = fy - (y0 as f64);
        let idx = |gx: usize, gy: usize| gy * 4 + gx;
        let vx = (self.vx[idx(x0, y0)] * (1.0 - tx) + self.vx[idx(x1, y0)] * tx) * (1.0 - ty)
            + (self.vx[idx(x0, y1)] * (1.0 - tx) + self.vx[idx(x1, y1)] * tx) * ty;
        let vy = (self.vy[idx(x0, y0)] * (1.0 - tx) + self.vy[idx(x1, y0)] * tx) * (1.0 - ty)
            + (self.vy[idx(x0, y1)] * (1.0 - tx) + self.vy[idx(x1, y1)] * tx) * ty;
        (vx, vy)
    }
}

/// 广角镜头对齐模型: 去畸变 → 单应 (天球转动的透视) → 加回畸变。
/// 二/三阶多项式在画面四角偏差可达 2–6px (Xiaomi 15 Ultra 广角实拍实测), 此模型
/// 按成像几何建模, 同一对帧四角中位残差 0.14–0.54px。坐标归一化到半对角线。
#[derive(Debug, Clone, Copy)]
pub struct LensWarp {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    /// 去畸变: u = p·(1 + k1 r² + k2 r⁴ + k3 r⁶)
    pub k: [f64; 3],
    pub h: [f64; 8],
    /// 加畸变 (k 的反函数多项式, r² .. r⁸), 逐像素映射免迭代
    pub ki: [f64; 4],
}

impl LensWarp {
    fn undistort(k: &[f64], u: f64, v: f64) -> (f64, f64) {
        let r2 = u * u + v * v;
        let s = 1.0 + r2 * (k[0] + r2 * (k[1] + r2 * k[2]));
        (u * s, v * s)
    }

    fn project(h: &[f64], u: f64, v: f64) -> (f64, f64) {
        let d = h[6] * u + h[7] * v + 1.0;
        ((h[0] * u + h[1] * v + h[2]) / d, (h[3] * u + h[4] * v + h[5]) / d)
    }

    /// 拟合参数 p = [k1,k2,k3, h0..h7] 下的归一化映射 (反畸变用不动点迭代)。
    fn eval(p: &[f64; 11], u: f64, v: f64) -> (f64, f64) {
        let (a, b) = Self::undistort(&p[..3], u, v);
        let (qx, qy) = Self::project(&p[3..], a, b);
        let (mut x, mut y) = (qx, qy);
        for _ in 0..16 {
            let r2 = x * x + y * y;
            let s = 1.0 + r2 * (p[0] + r2 * (p[1] + r2 * p[2]));
            x = qx / s;
            y = qy / s;
        }
        (x, y)
    }

    pub fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let (a, b) = Self::undistort(&self.k, (x - self.cx) / self.r, (y - self.cy) / self.r);
        let (qx, qy) = Self::project(&self.h, a, b);
        let r2 = qx * qx + qy * qy;
        let s = 1.0 + r2 * (self.ki[0] + r2 * (self.ki[1] + r2 * (self.ki[2] + r2 * self.ki[3])));
        (qx * s * self.r + self.cx, qy * s * self.r + self.cy)
    }
}

/// 拟合 k 的反函数多项式; 返回 (系数, 画面内最大往返误差, 归一化单位)。
fn inverse_radial(k: &[f64; 3]) -> Option<([f64; 4], f64)> {
    let mut samples = Vec::new();
    for i in 1..=110 {
        let rd = i as f64 * 0.01;
        let ru = LensWarp::undistort(k, rd, 0.0).0;
        if !ru.is_finite() || samples.last().map_or(false, |&(prev, _)| ru <= prev) {
            break; // 超出单调区
        }
        samples.push((ru, rd));
    }
    if samples.len() < 105 {
        return None; // 画面半对角线内 (含漂移余量) 必须单调
    }
    let mut m = vec![vec![0.0f64; 5]; 4];
    for &(ru, rd) in &samples {
        let r2 = ru * ru;
        let phi = [ru * r2, ru * r2 * r2, ru * r2 * r2 * r2, ru * r2 * r2 * r2 * r2];
        for i in 0..4 {
            for j in 0..4 {
                m[i][j] += phi[i] * phi[j];
            }
            m[i][4] += phi[i] * (rd - ru);
        }
    }
    let c = solve_dense(&mut m)?;
    let ki = [c[0], c[1], c[2], c[3]];
    let mut worst = 0.0f64;
    for &(ru, rd) in &samples {
        let r2 = ru * ru;
        let back = ru * (1.0 + r2 * (ki[0] + r2 * (ki[1] + r2 * (ki[2] + r2 * ki[3]))));
        worst = worst.max((back - rd).abs());
    }
    Some((ki, worst))
}

/// 增广矩阵 (n × n+1) 列主元高斯消元。
fn solve_dense(m: &mut [Vec<f64>]) -> Option<Vec<f64>> {
    let n = m.len();
    for c in 0..n {
        let piv = (c..n).max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))?;
        m.swap(c, piv);
        let d = m[c][c];
        if !d.is_finite() || d.abs() < 1e-18 {
            return None;
        }
        for r in 0..n {
            if r == c {
                continue;
            }
            let f = m[r][c] / d;
            for j in c..=n {
                m[r][j] -= f * m[c][j];
            }
        }
    }
    Some((0..n).map(|i| m[i][n] / m[i][i]).collect())
}

/// 在给定配对上做稳健 (Cauchy 权) Levenberg–Marquardt, 原地更新 p。
fn lens_lm(pairs: &[Pair], p: &mut [f64; 11], cx: f64, cy: f64, r: f64) {
    let scale = 1.2 / r;
    let pts: Vec<(f64, f64, f64, f64)> = pairs
        .iter()
        .map(|q| ((q.px - cx) / r, (q.py - cy) / r, (q.qx - cx) / r, (q.qy - cy) / r))
        .collect();
    let cost = |p: &[f64; 11]| -> f64 {
        pts.iter()
            .map(|&(u, v, tu, tv)| {
                let (a, b) = LensWarp::eval(p, u, v);
                (((a - tu).powi(2) + (b - tv).powi(2)) / (scale * scale)).ln_1p()
            })
            .sum()
    };
    let mut lambda = 1e-3;
    let mut best = cost(p);
    for _ in 0..30 {
        let mut jtj = vec![vec![0.0f64; 12]; 11];
        for &(u, v, tu, tv) in &pts {
            let (a, b) = LensWarp::eval(p, u, v);
            let e = [a - tu, b - tv];
            let w = 1.0 / (1.0 + (e[0] * e[0] + e[1] * e[1]) / (scale * scale));
            let mut jac = [[0.0f64; 11]; 2];
            for i in 0..11 {
                let mut pp = *p;
                pp[i] += 1e-6;
                let (a1, b1) = LensWarp::eval(&pp, u, v);
                jac[0][i] = (a1 - a) / 1e-6;
                jac[1][i] = (b1 - b) / 1e-6;
            }
            for d in 0..2 {
                for i in 0..11 {
                    for j in 0..11 {
                        jtj[i][j] += w * jac[d][i] * jac[d][j];
                    }
                    jtj[i][11] -= w * jac[d][i] * e[d];
                }
            }
        }
        let mut m = jtj.clone();
        for i in 0..11 {
            // 绝对项把小位移帧 (k 几乎不可观测) 的 k 拉住
            m[i][i] += lambda * (jtj[i][i] + 1e-6);
        }
        let Some(step) = solve_dense(&mut m) else { break };
        let mut cand = *p;
        for i in 0..11 {
            cand[i] += step[i];
        }
        let c = cost(&cand);
        if c.is_finite() && c < best {
            let gain = (best - c) / best.max(1e-12);
            *p = cand;
            best = c;
            lambda = (lambda * 0.3).max(1e-7);
            if gain < 1e-4 {
                break;
            }
        } else {
            lambda *= 8.0;
            if lambda > 1e4 {
                break;
            }
        }
    }
}

/// 以当前模型为起点拟合镜头模型; 配对半径逐步收紧, 边角星随模型变好被找回。
fn fit_lens(ref_b: &[Star], tgt_b: &[Star], base: &PtMap, w: i32, h: i32) -> Option<LensWarp> {
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let r = cx.hypot(cy);
    let first = correspond_mutual(ref_b, tgt_b, base, 6.0);
    if first.len() < MIN_PAIRS_LENS {
        return None;
    }
    let m = fit_affine_pairs(&first)?;
    let mut p = [0.0f64; 11];
    p[3] = m[0][0];
    p[4] = m[0][1];
    p[5] = (m[0][0] * cx + m[0][1] * cy + m[0][2] - cx) / r;
    p[6] = m[1][0];
    p[7] = m[1][1];
    p[8] = (m[1][0] * cx + m[1][1] * cy + m[1][2] - cy) / r;
    lens_lm(&first, &mut p, cx, cy, r);
    for radius in [8.0, 6.0, 4.0, 3.0] {
        let k = [p[0], p[1], p[2]];
        let (ki, _) = inverse_radial(&k)?;
        let mut h8 = [0.0; 8];
        h8.copy_from_slice(&p[3..]);
        let mut t = Transform::from_affine(m);
        t.lens = Some(LensWarp { cx, cy, r, k, h: h8, ki });
        let pairs = correspond_mutual(ref_b, tgt_b, &PtMap::Trans(Box::new(t)), radius);
        if pairs.len() < MIN_PAIRS_LENS {
            return None;
        }
        lens_lm(&pairs, &mut p, cx, cy, r);
    }
    if p.iter().any(|v| !v.is_finite()) || p[0].abs() > 0.25 || p[1].abs() > 0.25 || p[2].abs() > 0.15 {
        return None;
    }
    let k = [p[0], p[1], p[2]];
    let (ki, err) = inverse_radial(&k)?;
    if err * r > 0.2 {
        return None;
    }
    let mut h8 = [0.0; 8];
    h8.copy_from_slice(&p[3..]);
    Some(LensWarp { cx, cy, r, k, h: h8, ki })
}

/// 细化后的变换: 仿射或多项式 (二阶/三阶) 或镜头模型, 可选局部校正场。
#[derive(Debug, Clone)]
pub struct Transform {
    pub affine: [[f64; 3]; 2],
    pub poly: bool,
    pub cubic: bool,
    /// 有值时优先于仿射/多项式。
    pub lens: Option<LensWarp>,
    pub coef_x: Vec<f64>,
    pub coef_y: Vec<f64>,
    pub ncx: f64,
    pub ncy: f64,
    pub ns: f64,
    pub pair_count: i32,
    pub median_residual: f64,
    /// v3.1 全星表校验 (assess_transform) 结果: 最近邻中位误差 / ≤2px 比例 /
    /// 参与校验星数。由 refine_from 在返回前写入; 手工构造的变换为 NaN/0。
    pub val_median: f64,
    pub val_frac2: f64,
    pub val_n: i32,
    pub corr: Option<CorrGrid>,
    /// v36.20: 细局部场 (局部线性核回归, 边缘感知)。
    pub fine: Option<FineField>,
    /// 校正场插值所需的画面尺寸 (map 时由调用方传入的 w/h 优先; 此为兜底)
    pub corr_w: i32,
    pub corr_h: i32,
    /// 诊断: [三阶判定码(0未试,1采用,2增益不足,3环带否决,4角框否决,5健全性否决), 旧模型整体中位, 三阶整体中位, 4x4场旧中位, 4x4场新中位, 4x4场码(0未试,1采用,2否决)]
    pub dbg: [f32; 6],
    /// 边缘延伸诊断: [码(0未试,1采用,2增益不足,3健全性否决), 边带2px匹配率(前), 边带匹配率(后), 边带星数]
    pub edge_dbg: [f32; 6],
    /// 彗星对齐预平移 (参考系坐标, px): map(x,y) 先把输入坐标平移
    /// (x+pre_shift[0], y+pre_shift[1]) 再走原映射。默认 [0,0] 时
    /// x+0.0 与 x 逐位相同, 既有路径产物不变。由 LinOptions.
    /// frame_offsets 在对齐相位后注入 (星空变换复合彗星运动)。
    pub pre_shift: [f64; 2],
}

impl Transform {
    pub fn from_affine(m: [[f64; 3]; 2]) -> Transform {
        Transform {
            affine: m,
            poly: false,
            cubic: false,
            lens: None,
            coef_x: Vec::new(),
            coef_y: Vec::new(),
            ncx: 0.0,
            ncy: 0.0,
            ns: 1.0,
            pair_count: 0,
            median_residual: f64::NAN,
            val_median: f64::NAN,
            val_frac2: f64::NAN,
            val_n: 0,
            corr: None,
            fine: None,
            corr_w: 0,
            corr_h: 0,
            dbg: [f32::NAN; 6],
            edge_dbg: [f32::NAN; 6],
            pre_shift: [0.0, 0.0],
        }
    }

    /// ref 坐标 -> target 坐标 (warp 采样映射), 不含局部校正。
    pub fn map_base(&self, x: f64, y: f64) -> (f64, f64) {
        if let Some(l) = &self.lens {
            l.map(x, y)
        } else if self.poly {
            let u = (x - self.ncx) / self.ns;
            let v = (y - self.ncy) / self.ns;
            let phi: &[f64] = if self.coef_x.len() >= 10 {
                &[
                    1.0,
                    u,
                    v,
                    u * u,
                    u * v,
                    v * v,
                    u * u * u,
                    u * u * v,
                    u * v * v,
                    v * v * v,
                ]
            } else {
                &[1.0, u, v, u * u, u * v, v * v]
            };
            let mut qx = 0.0;
            let mut qy = 0.0;
            for i in 0..phi.len() {
                qx += self.coef_x[i] * phi[i];
                qy += self.coef_y[i] * phi[i];
            }
            (qx * self.ns + self.ncx, qy * self.ns + self.ncy)
        } else {
            (
                self.affine[0][0] * x + self.affine[0][1] * y + self.affine[0][2],
                self.affine[1][0] * x + self.affine[1][1] * y + self.affine[1][2],
            )
        }
    }

    fn add_fine(&self, x: f64, y: f64, qx: f64, qy: f64) -> (f64, f64) {
        match &self.fine {
            Some(f) => {
                let (dx, dy) = f.sample(x, y, self.corr_w.max(1), self.corr_h.max(1));
                (qx + dx, qy + dy)
            }
            None => (qx, qy),
        }
    }

    /// ref 坐标 -> target 坐标 (含已采用的局部校正场)。
    pub fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let x = x + self.pre_shift[0];
        let y = y + self.pre_shift[1];
        let (qx, qy) = self.map_base(x, y);
        if let Some(c) = &self.corr {
            let (dx, dy) = c.sample(x, y, self.corr_w, self.corr_h);
            self.add_fine(x, y, qx + dx, qy + dy)
        } else {
            self.add_fine(x, y, qx, qy)
        }
    }
}

/// 内部点映射 (仿射或变换)。
#[derive(Clone)]
pub enum PtMap {
    Affine([[f64; 3]; 2]),
    Trans(Box<Transform>),
    /// 链式救援的组合映射: 先 first (None=恒等), 再 second。
    Comp(Option<Box<Transform>>, Box<Transform>),
}
impl PtMap {
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        match self {
            PtMap::Affine(m) => (
                m[0][0] * x + m[0][1] * y + m[0][2],
                m[1][0] * x + m[1][1] * y + m[1][2],
            ),
            PtMap::Trans(t) => t.map(x, y),
            PtMap::Comp(first, second) => {
                let q = match first {
                    Some(t) => t.map(x, y),
                    None => (x, y),
                };
                second.map(q.0, q.1)
            }
        }
    }
}

fn affine_map(m: [[f64; 3]; 2]) -> PtMap {
    PtMap::Affine(m)
}

fn poly_map(coef_x: &[f64], coef_y: &[f64], ncx: f64, ncy: f64, ns: f64) -> PtMap {
    let mut t = Transform::from_affine([[0.0; 3]; 2]);
    t.poly = true;
    t.cubic = coef_x.len() >= 10;
    t.coef_x = coef_x.to_vec();
    t.coef_y = coef_y.to_vec();
    t.ncx = ncx;
    t.ncy = ncy;
    t.ns = ns;
    PtMap::Trans(Box::new(t))
}

// ================= FOCAS 三角形匹配 =================

pub fn align(ref_stars: &[Star], target_stars: &[Star]) -> Option<[[f64; 3]; 2]> {
    align_n(ref_stars, target_stars, NOBJS, TOL)
}

fn align_n(ref_stars: &[Star], target_stars: &[Star], nobjs: i32, tol: f64) -> Option<[[f64; 3]; 2]> {
    let na = (nobjs as usize).min(ref_stars.len()) as i32;
    let nb = (nobjs as usize).min(target_stars.len()) as i32;
    if na < 3 || nb < 3 {
        return None;
    }
    let tri_a = generate_triangle_list(ref_stars, na);
    let tri_b = generate_triangle_list(target_stars, nb);
    if tri_a.is_empty() || tri_b.is_empty() {
        return None;
    }
    let mut matches = [[0i32; MAX_MATCH]; 3];
    let k = find_matches(na, nb, &tri_a, &tri_b, &mut matches, tol);
    if (k as i32) < MIN_MATCH {
        return None;
    }
    find_transform(&matches, k, ref_stars, target_stars)
}

fn sides_pos(i: i32, j: i32, n: i32) -> usize {
    if i < j {
        (i * (2 * n - i - 3) / 2 + j) as usize
    } else {
        (j * (2 * n - j - 3) / 2 + i) as usize
    }
}

fn tri(s1: i32, s2: i32, s3: i32) -> Triangle {
    Triangle { s1, s2, s3, x: 0.0, y: 0.0 }
}

fn generate_triangle_list(list: &[Star], nobjs: i32) -> Vec<Triangle> {
    let mut tris = Vec::new();
    let mut sides = vec![0f32; (nobjs * (nobjs - 1) / 2 + 1) as usize];
    for i in 0..nobjs {
        for j in (i + 1)..nobjs {
            let h1 = list[i as usize].x - list[j as usize].x;
            let h2 = list[i as usize].y - list[j as usize].y;
            sides[sides_pos(i, j, nobjs)] = (h1 * h1 + h2 * h2).sqrt();
        }
    }
    for i in 0..(nobjs - 2) {
        for j in (i + 1)..(nobjs - 1) {
            for k in (j + 1)..nobjs {
                let di = sides[sides_pos(i, j, nobjs)];
                let dj = sides[sides_pos(j, k, nobjs)];
                let dk = sides[sides_pos(k, i, nobjs)];
                let (a, b, c, mut t);
                if dk > dj {
                    if dk > di {
                        if dj > di {
                            a = dk;
                            b = dj;
                            c = di;
                            t = tri(k, i, j);
                        } else {
                            a = dk;
                            b = di;
                            c = dj;
                            t = tri(i, k, j);
                        }
                    } else {
                        a = di;
                        b = dk;
                        c = dj;
                        t = tri(i, j, k);
                    }
                } else if dj > di {
                    if di > dk {
                        a = dj;
                        b = di;
                        c = dk;
                        t = tri(j, k, i);
                    } else {
                        a = dj;
                        b = dk;
                        c = di;
                        t = tri(k, j, i);
                    }
                } else {
                    a = di;
                    b = dj;
                    c = dk;
                    t = tri(j, i, k);
                }
                if a > 0.0 && b / a < 0.9 {
                    t.x = b / a;
                    t.y = c / a;
                    tris.push(t);
                }
            }
        }
    }
    tris
}

fn find_matches(
    na: i32,
    nb: i32,
    tri_a: &[Triangle],
    tri_b: &[Triangle],
    matches: &mut [[i32; MAX_MATCH]; 3],
    tol: f64,
) -> usize {
    let mut table = vec![vec![0i32; nb as usize]; na as usize];
    let mut sorted_b: Vec<Triangle> = tri_b.to_vec();
    sorted_b.sort_by(|a, b| a.x.total_cmp(&b.x));
    let bx: Vec<f32> = sorted_b.iter().map(|t| t.x).collect();
    for ta in tri_a {
        let first = lower_bound(&bx, (ta.x as f64 - tol) as f32);
        let last = upper_bound(&bx, (ta.x as f64 + tol) as f32) as i32 - 1;
        let mut i = first as i32;
        while i <= last && (i as usize) < sorted_b.len() {
            let tb = &sorted_b[i as usize];
            let temp2 = (ta.y - tb.y) as f64;
            if temp2.abs() < tol { // 旧 temp2<tol 靠内层 dist 判定兜底, 仅多算; abs 后等值
                let temp1 = (ta.x - tb.x) as f64;
                let dist = temp1 * temp1 + temp2 * temp2;
                if dist < tol * tol {
                    table[ta.s1 as usize][tb.s1 as usize] += 1;
                    table[ta.s2 as usize][tb.s2 as usize] += 1;
                    table[ta.s3 as usize][tb.s3 as usize] += 1;
                }
            }
            i += 1;
        }
    }
    let mut pairs: Vec<[i32; 3]> = Vec::new();
    for i in 0..na {
        for j in 0..nb {
            if table[i as usize][j as usize] > 0 {
                pairs.push([i, j, table[i as usize][j as usize]]);
            }
        }
    }
    pairs.sort_by(|a, b| b[2].cmp(&a[2]));
    let kth = (NOBJS as usize).min(pairs.len());
    let vote_floor = if kth > 0 { pairs[kth - 1][2] } else { 0 };
    let mut k = 0usize;
    for i in 0..pairs.len() {
        if k >= MAX_MATCH {
            break;
        }
        if pairs[i][2] < vote_floor {
            break;
        }
        matches[0][k] = pairs[i][0];
        matches[1][k] = pairs[i][1];
        matches[2][k] = pairs[i][2];
        k += 1;
    }
    k
}

fn lower_bound(a: &[f32], key: f32) -> usize {
    let (mut lo, mut hi) = (0usize, a.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if a[mid] < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn upper_bound(a: &[f32], key: f32) -> usize {
    let (mut lo, mut hi) = (0usize, a.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if a[mid] <= key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn find_transform(
    matches_in: &[[i32; MAX_MATCH]; 3],
    m_in: usize,
    list1: &[Star],
    list2: &[Star],
) -> Option<[[f64; 3]; 2]> {
    let mut matches = *matches_in;
    let mut m = m_in;
    if (m as i32) < MIN_MATCH {
        return None;
    }
    let j = m.min(12);
    let mut xfrm = fit_affine(&matches, j, list1, list2)?;
    loop {
        let mut res = vec![0f64; m];
        for i in 0..m {
            let s1 = &list1[matches[0][i] as usize];
            let s2 = &list2[matches[1][i] as usize];
            let x = xfrm[0][0] * (s1.x as f64) + xfrm[0][1] * (s1.y as f64) + xfrm[0][2];
            let y = xfrm[1][0] * (s1.x as f64) + xfrm[1][1] * (s1.y as f64) + xfrm[1][2];
            let dx = x - (s2.x as f64);
            let dy = y - (s2.y as f64);
            res[i] = dx * dx + dy * dy;
        }
        let mut sorted = res.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let mut idx = (0.6 * (m as f64)) as usize;
        if idx >= m {
            idx = m - 1;
        }
        let clip = CLIP * sorted[idx];
        if clip >= sorted[m - 1] {
            break;
        }
        let mut kept = [[0i32; MAX_MATCH]; 3];
        let mut cnt = 0usize;
        for i in 0..m {
            if res[i] < clip {
                kept[0][cnt] = matches[0][i];
                kept[1][cnt] = matches[1][i];
                kept[2][cnt] = matches[2][i];
                cnt += 1;
            }
        }
        if (cnt as i32) < MIN_MATCH {
            return None;
        }
        matches = kept;
        m = cnt;
        xfrm = fit_affine(&matches, m, list1, list2)?;
    }
    Some(xfrm)
}

fn fit_affine(
    matches: &[[i32; MAX_MATCH]; 3],
    count: usize,
    list1: &[Star],
    list2: &[Star],
) -> Option<[[f64; 3]; 2]> {
    let (mut sxx, mut sxy, mut sx, mut syy, mut sy) = (0f64, 0f64, 0f64, 0f64, 0f64);
    let (mut sxx_, mut syx, mut sx_out, mut sxy_out, mut syy_out, mut sy_out) =
        (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for i in 0..count {
        let s1 = &list1[matches[0][i] as usize];
        let s2 = &list2[matches[1][i] as usize];
        let (x, y) = (s1.x as f64, s1.y as f64);
        let (xx, yy) = (s2.x as f64, s2.y as f64);
        sxx += x * x;
        sxy += x * y;
        sx += x;
        syy += y * y;
        sy += y;
        sxx_ += x * xx;
        syx += y * xx;
        sx_out += xx;
        sxy_out += x * yy;
        syy_out += y * yy;
        sy_out += yy;
    }
    let a = [[sxx, sxy, sx], [sxy, syy, sy], [sx, sy, count as f64]];
    let ux = solve3(&a, &[sxx_, syx, sx_out])?;
    let uy = solve3(&a, &[sxy_out, syy_out, sy_out])?;
    Some([[ux[0], ux[1], ux[2]], [uy[0], uy[1], uy[2]]])
}

/// 3x3 高斯消元 + 列主元, 奇异返回 None。
pub fn solve3(a: &[[f64; 3]; 3], b: &[f64; 3]) -> Option<[f64; 3]> {
    let mut m = [[0f64; 4]; 3];
    for i in 0..3 {
        m[i][0] = a[i][0];
        m[i][1] = a[i][1];
        m[i][2] = a[i][2];
        m[i][3] = b[i];
    }
    for col in 0..3 {
        let mut piv = col;
        for r in (col + 1)..3 {
            if m[r][col].abs() > m[piv][col].abs() {
                piv = r;
            }
        }
        if m[piv][col].abs() < 1e-12 {
            return None;
        }
        m.swap(col, piv);
        for r in (col + 1)..3 {
            let f = m[r][col] / m[col][col];
            for c in col..4 {
                m[r][c] -= f * m[col][c];
            }
        }
    }
    let mut x = [0f64; 3];
    for i in (0..3).rev() {
        let mut s = m[i][3];
        for c in (i + 1)..3 {
            s -= m[i][c] * x[c];
        }
        x[i] = s / m[i][i];
    }
    Some(x)
}

/// n x n 高斯消元 + 列主元, 奇异返回 None。
pub fn solve_n(a_in: &[Vec<f64>], b: &[f64]) -> Option<Vec<f64>> {
    let n = b.len();
    let mut m: Vec<Vec<f64>> = vec![vec![0.0; n + 1]; n];
    for i in 0..n {
        m[i][..n].copy_from_slice(&a_in[i][..n]);
        m[i][n] = b[i];
    }
    for col in 0..n {
        let mut piv = col;
        for r in (col + 1)..n {
            if m[r][col].abs() > m[piv][col].abs() {
                piv = r;
            }
        }
        if m[piv][col].abs() < 1e-13 {
            return None;
        }
        m.swap(col, piv);
        for r in (col + 1)..n {
            let f = m[r][col] / m[col][col];
            for c in col..=n {
                m[r][c] -= f * m[col][c];
            }
        }
    }
    let mut x = vec![0f64; n];
    for i in (0..n).rev() {
        let mut s = m[i][n];
        for c in (i + 1)..n {
            s -= m[i][c] * x[c];
        }
        x[i] = s / m[i][i];
    }
    Some(x)
}

// ================= 细化配准 =================

#[derive(Debug, Clone, Copy)]
pub struct Pair {
    pub px: f64,
    pub py: f64,
    pub qx: f64,
    pub qy: f64,
    pub value: f64,
    pub ref_idx: i32,
    pub target_idx: i32,
    pub dist: f64,
}

const GRID_X: i32 = 6;
const GRID_Y: i32 = 4;
const PER_CELL: usize = 40;
const MIN_PAIRS_REFINE: usize = 24;
const MIN_PAIRS_POLY: usize = 60;
const MIN_PAIRS_CUBIC: usize = 120;
const MIN_PAIRS_LENS: usize = 120;

thread_local! {
    static LAST_REJECT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn set_reject(msg: String) {
    LAST_REJECT.with(|c| *c.borrow_mut() = Some(msg));
}

/// 取走最近一次 `align_refined` / `align_with_init` 返回 None 的原因（诊断用，取后清空）。
pub fn take_last_reject() -> Option<String> {
    LAST_REJECT.with(|c| c.borrow_mut().take())
}

/// 跨格式畸变差径向种子: 网格搜索 k1 (纯径向缩放, ki=0 使 LensWarp
/// 退化为单向径向映射) 与全局缩放, 以亮星对应数为证据 (半径随画布缩放, 半尺寸 5px)。
/// 对应数 <40 视为无可信种子 (异场景/位移过大)。
fn radial_seed(ref_stars: &[Star], target_stars: &[Star], w: i32, h: i32) -> Option<Transform> {
    let ref_b = sub_list(ref_stars, 0, 400);
    let tgt_b = sub_list(target_stars, 0, 400);
    if ref_b.len() < 40 || tgt_b.len() < 40 {
        return None;
    }
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let r = cx.hypot(cy);
    let mut best: Option<(usize, Transform)> = None;
    for scale in [0.994f64, 0.997, 1.0, 1.003] {
        let mut ki_step = -50i32;
        while ki_step <= 50 {
            let k1 = ki_step as f64 * 0.002;
            ki_step += 1;
            if k1 == 0.0 && scale == 1.0 {
                continue; // 恒等种子另行尝试
            }
            let mut t = Transform::from_affine([
                [scale, 0.0, cx * (1.0 - scale)],
                [0.0, scale, cy * (1.0 - scale)],
            ]);
            t.lens = Some(LensWarp {
                cx,
                cy,
                r,
                k: [k1, 0.0, 0.0],
                h: [scale, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0],
                ki: [0.0; 4],
            });
            let map = PtMap::Trans(Box::new(t.clone()));
            let n = correspond(ref_b, tgt_b, &map, (w as f64 / 600.0).max(5.0)).len();
            if best.as_ref().map_or(true, |(bn, _)| n > *bn) {
                best = Some((n, t));
            }
        }
    }
    if std::env::var_os("SF_ALIGN_DEBUG").is_some() {
        match &best {
            Some((n, t)) => eprintln!(
                "[align-debug] radial_seed best pairs={} k1={:.3} scale={:.3}",
                n,
                t.lens.map(|l| l.k[0]).unwrap_or(f64::NAN),
                t.affine[0][0]
            ),
            None => eprintln!("[align-debug] radial_seed none"),
        }
    }
    match best {
        Some((n, t)) if n >= 40 => Some(t),
        _ => None,
    }
}

/// 径向种子专用细化: 直接拟合 map(u) = scale·u·(1+k1 r²+k2 r⁴)+t
/// (u 为半对角线归一化坐标), 半径退火重配对。通用 refine_from 的
/// 仿射/多项式候选无法表示径向畸变差, 会以子集内点残差胜出后把
/// 全图映射带偏 (Farm 实测), 故跨格式种子走此专用路径; 结果仍须
/// 过 try_align 规划验收门。
fn radial_refine(
    ref_stars: &[Star],
    target_stars: &[Star],
    w: i32,
    h: i32,
    seed: Transform,
) -> Option<Transform> {
    let ref_b = sub_list(ref_stars, 0, 2000);
    let tgt_b = sub_list(target_stars, 0, 2000);
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let r = cx.hypot(cy);
    let lens = seed.lens?;
    // p = [k1, k2, k3, scale, tx(px), ty(px), theta(rad)]
    let mut p = [lens.k[0], 0.0, 0.0, lens.h[0], 0.0, 0.0, 0.0];
    let make = |p: &[f64; 7]| -> Transform {
        let (c, sn) = (p[6].cos(), p[6].sin());
        let mut t = Transform::from_affine([
            [p[3] * c, -p[3] * sn, cx * (1.0 - p[3] * c) + cy * p[3] * sn + p[4]],
            [p[3] * sn, p[3] * c, cy * (1.0 - p[3] * c) - cx * p[3] * sn + p[5]],
        ]);
        t.lens = Some(LensWarp {
            cx,
            cy,
            r,
            k: [p[0], p[1], p[2]],
            h: [p[3] * c, -p[3] * sn, p[4] / r, p[3] * sn, p[3] * c, p[5] / r, 0.0, 0.0],
            ki: [0.0; 4],
        });
        t
    };
    let eval = |p: &[f64; 7], x: f64, y: f64| -> (f64, f64) {
        let (u, v) = ((x - cx) / r, (y - cy) / r);
        let r2 = u * u + v * v;
        let s = p[3] * (1.0 + r2 * (p[0] + r2 * (p[1] + r2 * p[2])));
        let (c, sn) = (p[6].cos(), p[6].sin());
        let (dx, dy) = ((x - cx) * s, (y - cy) * s);
        (cx + dx * c - dy * sn + p[4], cy + dx * sn + dy * c + p[5])
    };
    let mut current = seed;
    let rscale = (w as f64 / 3032.0).max(1.0);
    for radius in [12.0f64, 8.0, 6.0, 4.0, 3.0, 2.5].map(|x| x * rscale) {
        let map = PtMap::Trans(Box::new(current.clone()));
        let pairs = correspond_mutual(ref_b, tgt_b, &map, radius);
        if pairs.len() < 40 {
            break;
        }
        // Gauss-Newton 数值雅可比 + Huber 权重, 7 参数
        for _ in 0..24 {
            let mut ata = vec![vec![0.0f64; 7]; 7];
            let mut atb = vec![0.0f64; 7];
            let steps = [1e-4, 1e-4, 1e-4, 1e-5, 0.05, 0.05, 1e-6];
            for q in &pairs {
                let (mx, my) = eval(&p, q.px, q.py);
                let (ex, ey) = (q.qx - mx, q.qy - my);
                let dist = (ex * ex + ey * ey).sqrt();
                let weight = 1.0 / (1.0 + dist / 2.0);
                let mut jac = [[0.0f64; 7]; 2];
                for j in 0..7 {
                    let mut pp = p;
                    pp[j] += steps[j];
                    let (ax, ay) = eval(&pp, q.px, q.py);
                    jac[0][j] = (ax - mx) / steps[j];
                    jac[1][j] = (ay - my) / steps[j];
                }
                for a in 0..7 {
                    atb[a] += weight * (jac[0][a] * ex + jac[1][a] * ey);
                    for b in 0..7 {
                        ata[a][b] += weight * (jac[0][a] * jac[0][b] + jac[1][a] * jac[1][b]);
                    }
                }
            }
            for a in 0..7 {
                ata[a][a] += 1e-9;
            }
            let dp = solve_n(&ata, &atb)?;
            let mut max_step = 0.0f64;
            for j in 0..7 {
                p[j] += dp[j];
                max_step = max_step.max(dp[j].abs());
            }
            if !p.iter().all(|v| v.is_finite()) || p[0].abs() > 0.3 || p[1].abs() > 0.3 || p[2].abs() > 0.3 || p[6].abs() > 0.05 {
                return None;
            }
            if max_step < 1e-7 {
                break;
            }
        }
        current = make(&p);
    }
    let map = PtMap::Trans(Box::new(current.clone()));
    let pairs = correspond(ref_stars, target_stars, &map, 3.0 * rscale);
    if pairs.len() < 40 {
        return None;
    }
    let asm = assess_transform(ref_stars, target_stars, &map, w, h);
    current.pair_count = pairs.len() as i32;
    current.median_residual = median(&residuals(&map, &pairs));
    current.val_median = asm.nn_median;
    current.val_frac2 = asm.frac_le2;
    current.val_n = asm.n_eval;
    if std::env::var_os("SF_ALIGN_DEBUG").is_some() {
        eprintln!(
            "[align-debug] radial_refine k1={:.4} k2={:.4} k3={:.4} scale={:.4} t=({:.1},{:.1}) pairs={} resid={:.2} val_med={:.2} frac2={:.2}",
            p[0], p[1], p[2], p[3], p[4], p[5], current.pair_count,
            current.median_residual, current.val_median, current.val_frac2
        );
    }
    Some(current)
}

/// 小位移平移种子兜底: 三角形匹配在星点少/弥散结构主导时无初值
/// (半合成包围当前数据: 星系核裁切检测星 <40, 全后期/干净/HDR
/// 开关四臂同败, 与后期开关无关), 但包围轮拍/三脚架序列帧间
/// 本就是小位移。用星对差分直方图 (2px 箱, ±96px) 找主导平移,
/// 再走常规细化; 结果仍须过 try_align 验收门, 异场景不误采用。
fn translation_seed(
    ref_stars: &[Star],
    target_stars: &[Star],
    w: i32,
    h: i32,
    use_corr: bool,
) -> Option<Transform> {
    if ref_stars.len() < 12 || target_stars.len() < 12 {
        return None;
    }
    let brightest = |l: &[Star]| -> Vec<Star> {
        let mut v: Vec<Star> = l.iter()
            .filter(|s| s.x.is_finite() && s.y.is_finite())
            .copied().collect();
        v.sort_by(|a, b| b.peak.total_cmp(&a.peak));
        v.truncate(300);
        v
    };
    let ra = brightest(ref_stars);
    let tb = brightest(target_stars);
    let mut hist: HashMap<(i32, i32), (usize, f64, f64)> = HashMap::new();
    for a in &ra {
        for b in &tb {
            let dx = b.x as f64 - a.x as f64;
            let dy = b.y as f64 - a.y as f64;
            if dx.abs() > 96.0 || dy.abs() > 96.0 {
                continue;
            }
            let key = ((dx / 2.0).round() as i32, (dy / 2.0).round() as i32);
            let e = hist.entry(key).or_insert((0, 0.0, 0.0));
            e.0 += 1;
            e.1 += dx;
            e.2 += dy;
        }
    }
    let (cnt, sx, sy) = hist.values().copied().max_by_key(|v| v.0)?;
    let need = ((ra.len().min(tb.len()) as f64) * 0.4).ceil() as usize;
    if cnt < 12.max(need) {
        if std::env::var_os("SF_ALIGN_DEBUG").is_some() {
            eprintln!("[align-debug] translation_seed best bin={} need={} stars={}/{}",
                cnt, 12.max(need), ref_stars.len(), target_stars.len());
        }
        return None;
    }
    let (dx, dy) = (sx / cnt as f64, sy / cnt as f64);
    let mut seed = Transform::from_affine([[1.0, 0.0, dx], [0.0, 1.0, dy]]);
    let seed_map = PtMap::Trans(Box::new(seed.clone()));
    let pairs = correspond(ref_stars, target_stars, &seed_map, 4.0);
    if pairs.len() < 12 {
        return None;
    }
    seed.pair_count = pairs.len() as i32;
    seed.median_residual = median(&residuals(&seed_map, &pairs));
    if std::env::var_os("SF_ALIGN_DEBUG").is_some() {
        eprintln!("[align-debug] translation_seed d=({:.1},{:.1}) bin={} pairs={} resid={:.2}",
            dx, dy, cnt, seed.pair_count, seed.median_residual);
    }
    let mut tf = refine_from_radii(
        ref_stars, target_stars, w, h,
        affine_map(seed.affine), Some(seed.clone()), use_corr,
        &[6.0, 4.0, 3.0, 6.0, 4.0, 3.0],
    )?;
    if tf.pair_count <= 0 {
        tf.pair_count = seed.pair_count;
        tf.median_residual = seed.median_residual;
    }
    Some(tf)
}

pub fn align_refined(ref_stars: &[Star], target_stars: &[Star], w: i32, h: i32, use_corr: bool) -> Option<Transform> {
    let attempts: [[f64; 3]; 6] = [
        [NOBJS as f64, TOL, 0.0],
        [64.0, 0.006, 0.0],
        [80.0, 0.010, 0.0],
        [64.0, 0.012, 15.0],
        // 跨格式几何口径差兜底 (第二梯队残留): 机内 JPG 已做镜头畸变
        // 校正 + 裁切, 与 RAW 未校正几何的三角形边长比系统性偏移,
        // 常规容差下无初始变换 (Farm Drill RAW+机内 JPG 实测)。
        // 放宽容差只在前面全部失败时才走到, 正常序列产物不变;
        // 拟合结果仍须过规划验收门 (try_align) 才会被采用。
        [48.0, 0.020, 0.0],
        [40.0, 0.030, 0.0],
    ];
    let mut m0: Option<[[f64; 3]; 2]> = None;
    for at in &attempts {
        let n_obj = at[0] as i32;
        let tol = at[1];
        let skip = at[2] as i32;
        let r_sub = sub_list(ref_stars, skip, skip + n_obj.max(120));
        let t_sub = sub_list(target_stars, skip, skip + n_obj.max(120));
        if let Some(m) = align_n(r_sub, t_sub, n_obj, tol) {
            if scale_ok(&m) {
                m0 = Some(m);
                break;
            }
        }
    }
    // 最后兜底: 径向畸变差种子 + 恒等种子细化。机内 JPG 已做
    // 镜头畸变校正, 与 RAW 未校正几何的星点位移随半径增长
    // (Farm Drill 20mm 实测: 画面边缘约 48px@全分辨率),
    // 三角形边长比与恒等配对都失效。网格搜索径向系数 k1 与
    // 全局缩放, 以对应星对数为证据选种子, 再走径向专用细化;
    // 异场景帧配对残差/全星表校验不过验收门, 不会被误采用。
    // 只在三角形无初始变换或其细化被最终校验拒绝时走到
    // (放宽容差档可能给出错误初始变换, 细化失败后仍须兜底),
    // 正常序列不触发、产物不变。
    let fallback = |ref_stars: &[Star], target_stars: &[Star]| -> Option<Transform> {
        if let Some(tf) = translation_seed(ref_stars, target_stars, w, h, use_corr) {
            if accept_transform(&tf, ref_stars.len(), target_stars.len()) {
                return Some(tf);
            }
        }
        if let Some(seed) = radial_seed(ref_stars, target_stars, w, h) {
            match radial_refine(ref_stars, target_stars, w, h, seed) {
                Some(tf) => return Some(tf),
                None => {
                    if std::env::var_os("SF_ALIGN_DEBUG").is_some() {
                        eprintln!(
                            "[align-debug] radial refine rejected: {:?}",
                            take_last_reject()
                        );
                    }
                }
            }
        }
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        refine_from(
            ref_stars, target_stars, w, h, affine_map(identity), None, use_corr,
        )
    };
    let m0 = match m0 {
        Some(m) => m,
        None => {
            if let Some(tf) = fallback(ref_stars, target_stars) {
                return Some(tf);
            }
            set_reject("星点三角形匹配没有找到可信的初始变换".to_string());
            return None;
        }
    };
    let seed = Transform::from_affine(m0);
    match refine_from(ref_stars, target_stars, w, h, affine_map(m0), Some(seed), use_corr) {
        Some(tf) => Some(tf),
        None => {
            let reject = take_last_reject();
            match fallback(ref_stars, target_stars) {
                Some(tf) => Some(tf),
                None => {
                    if let Some(r) = reject {
                        set_reject(r);
                    }
                    None
                }
            }
        }
    }
}

pub fn align_with_init(
    ref_stars: &[Star],
    target_stars: &[Star],
    w: i32,
    h: i32,
    init_map: Option<PtMap>,
    use_corr: bool,
) -> Option<Transform> {
    let init_map = match init_map {
        Some(m) => m,
        None => {
            set_reject("没有初始映射".to_string());
            return None;
        }
    };
    refine_from(ref_stars, target_stars, w, h, init_map, None, use_corr)
}

struct Fit {
    affine: Option<[[f64; 3]; 2]>,
    coef_x: Vec<f64>,
    coef_y: Vec<f64>,
    ncx: f64,
    ncy: f64,
    ns: f64,
    inliers: Vec<Pair>,
    median_residual: f64,
}

fn refine_from(
    ref_stars: &[Star],
    target_stars: &[Star],
    w: i32,
    h: i32,
    init_map: PtMap,
    seed: Option<Transform>,
    use_corr: bool,
) -> Option<Transform> {
    refine_from_radii(
        ref_stars, target_stars, w, h, init_map, seed, use_corr,
        &[36.0, 18.0, 10.0, 6.0, 4.0, 3.0, 36.0, 18.0, 10.0, 6.0, 4.0, 3.0],
    )
}

fn refine_from_radii(
    ref_stars: &[Star],
    target_stars: &[Star],
    w: i32,
    h: i32,
    init_map: PtMap,
    seed: Option<Transform>,
    use_corr: bool,
    radii: &[f64],
) -> Option<Transform> {
    let ref_b = sub_list(ref_stars, 0, 2000);
    let tgt_b = sub_list(target_stars, 0, 2000);
    let mut current: Option<Transform> = seed;
    let mut cur_map: Option<PtMap> = Some(init_map);
    let mut best_med = f64::INFINITY;
    for &radius in radii {
        let mm = match &cur_map {
            Some(m) => m.clone(),
            None => break,
        };
        let mut pairs = correspond_mutual(ref_b, tgt_b, &mm, radius);
        if pairs.len() < MIN_PAIRS_REFINE {
            continue;
        }
        pairs = grid_balance(&pairs, w, h);
        let fa = match robust_fit_affine(&pairs) {
            Some(f) => f,
            None => continue,
        };
        // A robust fit may carry diagnostics without a usable affine matrix.
        // Treat that as a rejected candidate instead of panicking in the frame pipeline.
        let affine = match fa.affine {
            Some(m) => m,
            None => continue,
        };
        let mut cand = Transform::from_affine(affine);
        cand.pair_count = fa.inliers.len() as i32;
        cand.median_residual = fa.median_residual;
        if pairs.len() >= MIN_PAIRS_POLY {
            if let Some(fq) = robust_fit_quadratic(&pairs, w, h) {
                if fq.median_residual < 0.85 * fa.median_residual {
                    let mut tp = Transform::from_affine(affine);
                    tp.poly = true;
                    tp.cubic = false;
                    tp.coef_x = fq.coef_x.clone();
                    tp.coef_y = fq.coef_y.clone();
                    tp.ncx = fq.ncx;
                    tp.ncy = fq.ncy;
                    tp.ns = fq.ns;
                    tp.pair_count = fq.inliers.len() as i32;
                    tp.median_residual = fq.median_residual;
                    cand = tp;
                }
            }
        }
        if cand.median_residual < best_med {
            best_med = cand.median_residual;
            cur_map = Some(PtMap::Trans(Box::new(cand.clone())));
            current = Some(cand);
        }
    }
    let mut current = match current {
        Some(c) => c,
        None => {
            set_reject("在初始映射附近找不到足够的星对（每档半径都少于 24 对）".to_string());
            return None;
        }
    };
    let mut edge_pending: Option<[f32; 6]>;
    let mut dbg = [f32::NAN; 6];
    dbg[0] = 0.0;
    dbg[5] = 0.0;

    // --- v1.4: 三阶多项式后细化 (独立验证选择, 旧结果兜底) ---
    {
        let leg = current.clone();
        let leg_map = PtMap::Trans(Box::new(leg.clone()));
        let fit_pairs = grid_balance(&correspond_mutual(ref_b, tgt_b, &leg_map, 4.0), w, h);
        if fit_pairs.len() >= MIN_PAIRS_CUBIC {
            if let Some(fc) = robust_fit_cubic(&fit_pairs, w, h) {
                let cub_map = poly_map(&fc.coef_x, &fc.coef_y, fc.ncx, fc.ncy, fc.ns);
                let eval = correspond(ref_stars, target_stars, &leg_map, 6.0);
                if eval.len() >= 100 {
                    let ring_l = ring_medians(&leg_map, &eval, w, h);
                    let ring_u = ring_medians(&cub_map, &eval, w, h);
                    dbg[1] = ring_l[4] as f32;
                    dbg[2] = ring_u[4] as f32;
                    let mut adopt = ring_u[4] < 0.95 * ring_l[4];
                    dbg[0] = if adopt { 3.0 } else { 2.0 };
                    let ring_tol = [1.05, 1.05, 1.05, 1.15];
                    for ri in 0..4 {
                        if !adopt {
                            break;
                        }
                        if !ring_l[ri].is_nan() && !ring_u[ri].is_nan() && ring_u[ri] > (ring_tol[ri] * ring_l[ri]).max(ring_l[ri] + 0.04) {
                            adopt = false;
                        }
                    }
                    if adopt {
                        dbg[0] = 4.0;
                        let cor_l = corner_medians(&leg_map, &eval, w, h);
                        let cor_u = corner_medians(&cub_map, &eval, w, h);
                        for ci in 0..4 {
                            if !adopt {
                                break;
                            }
                            if cor_l[ci][1] >= 20.0
                                && cor_u[ci][1] >= 20.0
                                && cor_u[ci][0] > (1.10 * cor_l[ci][0]).max(cor_l[ci][0] + 0.08)
                            {
                                adopt = false;
                            }
                        }
                    }
                    if adopt {
                        dbg[0] = 5.0;
                        // v3.1 修复: 三次系数幅值 + 位移场健全性门 (不过则保留旧结果)。
                        // 环带/角框口径与毒化拟合共用同一批内点, 对其失明 (§17.2)。
                        if !cubic_coef_ok(&fc.coef_x, &fc.coef_y)
                            || !sanity_ok_for_map(&cub_map, ref_stars, target_stars, w, h)
                        {
                            adopt = false;
                        }
                    }
                    if adopt {
                        dbg[0] = 1.0;
                        let mut tp = Transform::from_affine(leg.affine);
                        tp.poly = true;
                        tp.cubic = true;
                        tp.coef_x = fc.coef_x.clone();
                        tp.coef_y = fc.coef_y.clone();
                        tp.ncx = fc.ncx;
                        tp.ncy = fc.ncy;
                        tp.ns = fc.ns;
                        tp.pair_count = fc.inliers.len() as i32;
                        tp.median_residual = fc.median_residual;
                        current = tp;
                    }
                }
            }
        }
    }

    // --- v36.19: 边缘延伸 (多项式在无星约束的边带外推会漂; 配对半径 4px 找不回边缘星,
    //     故用大半径在当前模型上重新配对, 重拟合三阶, 以边带 2px 匹配率为证据采用) ---
    {
        let base = current.clone();
        let base_map = PtMap::Trans(Box::new(base.clone()));
        let (r0, ntot) = edge_match_rate(ref_stars, target_stars, &base_map, w, h);
        let mut ed = [0.0f32, r0 as f32, r0 as f32, ntot as f32, 0.0, r0 as f32];
        if ntot >= 20 && r0 < 0.97 {
            let mut best: Option<(Transform, f64)> = None;
            let mut cur_map = base_map.clone();
            for rad in [10.0f64, 7.0, 5.0] {
                let pr = grid_balance(&correspond_mutual(ref_b, tgt_b, &cur_map, rad), w, h);
                if pr.len() < MIN_PAIRS_CUBIC {
                    break;
                }
                let fc = match robust_fit_cubic(&pr, w, h) {
                    Some(f) => f,
                    None => break,
                };
                let mut tp = Transform::from_affine(base.affine);
                tp.poly = true;
                tp.cubic = true;
                tp.coef_x = fc.coef_x.clone();
                tp.coef_y = fc.coef_y.clone();
                tp.ncx = fc.ncx;
                tp.ncy = fc.ncy;
                tp.ns = fc.ns;
                tp.pair_count = fc.inliers.len() as i32;
                tp.median_residual = fc.median_residual;
                let m = PtMap::Trans(Box::new(tp.clone()));
                let (r1, _) = edge_match_rate(ref_stars, target_stars, &m, w, h);
                if best.as_ref().map_or(r1 > r0, |b| r1 > b.1) {
                    best = Some((tp.clone(), r1));
                }
                cur_map = m;
            }
            ed[0] = 2.0;
            if let Some((tp, r1)) = best {
                let m = PtMap::Trans(Box::new(tp.clone()));
                let a0 = assess_transform(ref_stars, target_stars, &base_map, w, h);
                let a1 = assess_transform(ref_stars, target_stars, &m, w, h);
                ed[2] = r1 as f32;
                if r1 >= r0 + 0.03
                    && a1.frac_le2 + 0.005 >= a0.frac_le2
                    && a1.nn_median <= a0.nn_median * 1.05 + 0.01
                {
                    if cubic_coef_ok(&tp.coef_x, &tp.coef_y) && sanity_ok_for_map(&m, ref_stars, target_stars, w, h) {
                        current = tp;
                        ed[0] = 1.0;
                    } else {
                        ed[0] = 3.0;
                    }
                }
            }
        }
        edge_pending = Some(ed);
    }

    // --- v67.4.13: 镜头畸变 + 单应模型 (以 1.5px 紧匹配数增加为证据采用) ---
    if std::env::var_os("SF_NO_LENS").is_none() {
        let base_map = PtMap::Trans(Box::new(current.clone()));
        if let Some(lens) = fit_lens(ref_b, tgt_b, &base_map, w, h) {
            let mut cand = current.clone();
            cand.lens = Some(lens);
            cand.poly = false;
            cand.cubic = false;
            cand.coef_x.clear();
            cand.coef_y.clear();
            let m = PtMap::Trans(Box::new(cand.clone()));
            let n0 = correspond(ref_stars, target_stars, &base_map, 1.5).len();
            let n1 = correspond(ref_stars, target_stars, &m, 1.5).len();
            let a0 = assess_transform(ref_stars, target_stars, &base_map, w, h);
            let a1 = assess_transform(ref_stars, target_stars, &m, w, h);
            if n1 as f64 > n0 as f64 * 1.02
                && a1.frac_le2 + 0.002 >= a0.frac_le2
                && a1.nn_median <= a0.nn_median * 1.02 + 0.005
                && sanity_ok_for_map(&m, ref_stars, target_stars, w, h)
            {
                let pairs = correspond(ref_stars, target_stars, &m, 3.0);
                if !pairs.is_empty() {
                    cand.pair_count = pairs.len() as i32;
                    cand.median_residual = median(&residuals(&m, &pairs));
                }
                current = cand;
            }
        }
    }

    // --- v3.0 修复 #4: 4x4 局部残差校正 (证据门控, 同三阶的评估口径) ---
    if use_corr {
        let leg = current.clone();
        let leg_map = PtMap::Trans(Box::new(leg.clone()));
        let fit_pairs = correspond(ref_b, tgt_b, &leg_map, 4.0);
        if fit_pairs.len() >= 200 {
            if let Some(grid) = build_corr_grid(&leg_map, &fit_pairs, w, h) {
                let mut cand = leg.clone();
                cand.corr = Some(grid);
                cand.corr_w = w;
                cand.corr_h = h;
                let cand_map = PtMap::Trans(Box::new(cand.clone()));
                let eval = correspond(ref_stars, target_stars, &leg_map, 6.0);
                if eval.len() >= 100 {
                    let ring_l = ring_medians(&leg_map, &eval, w, h);
                    let ring_u = ring_medians(&cand_map, &eval, w, h);
                    dbg[3] = ring_l[4] as f32;
                    dbg[4] = ring_u[4] as f32;
                    let mut adopt = ring_u[4] < ring_l[4];
                    dbg[5] = 2.0;
                    let ring_tol = [1.05, 1.05, 1.05, 1.15];
                    for ri in 0..4 {
                        if !adopt {
                            break;
                        }
                        if !ring_l[ri].is_nan() && !ring_u[ri].is_nan() && ring_u[ri] > (ring_tol[ri] * ring_l[ri]).max(ring_l[ri] + 0.04) {
                            adopt = false;
                        }
                    }
                    if adopt {
                        let cor_l = corner_medians(&leg_map, &eval, w, h);
                        let cor_u = corner_medians(&cand_map, &eval, w, h);
                        for ci in 0..4 {
                            if !adopt {
                                break;
                            }
                            if cor_l[ci][1] >= 20.0
                                && cor_u[ci][1] >= 20.0
                                && cor_u[ci][0] > (1.10 * cor_l[ci][0]).max(cor_l[ci][0] + 0.08)
                            {
                                adopt = false;
                            }
                        }
                    }
                    if adopt {
                        dbg[5] = 1.0;
                        current = cand;
                    }
                }
            }
        }
    }

    // --- v36.20: 细局部场 (边缘感知的局部线性核回归), 以边带匹配率为证据 ---
    {
        let leg = current.clone();
        let leg_map = PtMap::Trans(Box::new(leg.clone()));
        let (r0, ntot) = edge_match_rate(ref_stars, target_stars, &leg_map, w, h);
        let pairs = correspond_mutual(ref_stars, target_stars, &leg_map, 8.0);
        let mut code = 0.0f32;
        let mut r1v = r0;
        if let Some(ff) = build_fine_field(&leg_map, &pairs, w, h) {
            let mut cand = leg.clone();
            cand.fine = Some(ff);
            cand.corr_w = w;
            cand.corr_h = h;
            let cm = PtMap::Trans(Box::new(cand.clone()));
            let (r1, _) = edge_match_rate(ref_stars, target_stars, &cm, w, h);
            r1v = r1;
            code = 2.0;
            let a0 = assess_transform(ref_stars, target_stars, &leg_map, w, h);
            let a1 = assess_transform(ref_stars, target_stars, &cm, w, h);
            // 镜头模型下边带匹配率本就接近上限, 再要求 +2% 会一律拒绝;
            // 此时以全星表最近邻中位下降 4% 为证据。
            let by_edge = r1 >= r0 + 0.02 && a1.nn_median <= a0.nn_median * 1.02 + 0.005;
            let by_median = leg.lens.is_some() && r1 + 0.005 >= r0 && a1.nn_median <= a0.nn_median * 0.96;
            if ntot >= 20 && (by_edge || by_median) && a1.frac_le2 + 0.003 >= a0.frac_le2 {
                if sanity_ok_for_map(&cm, ref_stars, target_stars, w, h) {
                    current = cand;
                    code = 1.0;
                } else {
                    code = 3.0;
                }
            }
        }
        if let Some(e) = edge_pending.as_mut() {
            e[4] = code;
            e[5] = r1v as f32;
        }
    }

    current.dbg = dbg;
    if let Some(e) = edge_pending {
        current.edge_dbg = e;
    }
    // --- 最终校验: 全星表对应中位残差 (统计口径与 v3.0 一致) ---
    let fin = current.clone();
    let fin_map = PtMap::Trans(Box::new(fin));
    let vpairs = correspond(ref_stars, target_stars, &fin_map, 6.0);
    if vpairs.len() >= 100 {
        let med = median(&residuals(&fin_map, &vpairs));
        current.pair_count = vpairs.len() as i32;
        current.median_residual = med;
        let med_limit = if accept_relaxed() { 2.6 } else { 2.0 };
        if med > med_limit {
            set_reject(format!("最终校验：全星表对应中位残差 {:.2}px，超过 {:.1}px", med, med_limit));
            return None;
        }
    }
    // --- v3.1 修复: 全星表校验 + 位移场健全性 (采用前的最后一道门) ---
    // 旧校验只统计 correspond 按模型自身预测找回的配对, 错误盆地的变换
    // 在其自洽区总能找回配对而中位依然漂亮, 且配对 <100 时整段跳过
    // (§17.2: _65_ 24 对纯仿射即由此放行)。assess_transform 对全部参考星
    // 逐星独立找最近邻, 未匹配计入距离上限, 不给自洽区留盲区。
    let asm = assess_transform(ref_stars, target_stars, &fin_map, w, h);
    current.val_median = asm.nn_median;
    current.val_frac2 = asm.frac_le2;
    current.val_n = asm.n_eval;
    if asm.n_eval >= 100 {
        if !assessment_ok(&asm) {
            set_reject(format!(
                "最终校验：全星表最近邻中位 {:.2}px（上限 {:.1}）/ 2px 命中率 {:.0}%（下限 {:.0}%）",
                asm.nn_median,
                accept_limits().0,
                asm.frac_le2 * 100.0,
                accept_limits().1 * 100.0
            ));
            return None;
        }
        let san = sanity_stats(&fin_map, w, h);
        if !sanity_ok_given_matches(&san, &asm) {
            set_reject(format!(
                "位移场健全性未过：雅可比行列式 {:.3}~{:.3}（常规允许 {:.2}~{:.2}），与相似变换最大偏离 {:.0}px（上限 {:.0}px）；全星表最近邻中位 {:.2}px、2px 命中 {:.0}%（评估 {} 颗）",
                san.det_min,
                san.det_max,
                ACCEPT_MIN_DET,
                ACCEPT_MAX_DET,
                san.sim_dev_max,
                ACCEPT_MAX_SIM_DEV,
                asm.nn_median,
                asm.frac_le2 * 100.0,
                asm.n_eval
            ));
            return None;
        }
        if current.cubic && !cubic_coef_ok(&current.coef_x, &current.coef_y) {
            set_reject("三次项系数过大（疑似发散拟合）".to_string());
            return None;
        }
    }
    Some(current)
}

/// 外圈 8% 边带内, 参考星在 2px 内找到对应的比例: (匹配率, 边带星数)。
pub fn edge_match_rate(ref_stars: &[Star], target_stars: &[Star], map: &PtMap, w: i32, h: i32) -> (f64, usize) {
    let mx = 0.08 * (w as f64);
    let my = 0.08 * (h as f64);
    let inb = |x: f64, y: f64| x < mx || y < my || x >= (w as f64) - mx || y >= (h as f64) - my;
    // 只统计"预测位置仍在目标帧内 (留 8px 边)"的星: 漂出画面的星本来就找不到对应
    let visible = |x: f64, y: f64| {
        let (qx, qy) = map.apply(x, y);
        qx >= 8.0 && qy >= 8.0 && qx < (w as f64) - 8.0 && qy < (h as f64) - 8.0
    };
    let total = ref_stars
        .iter()
        .filter(|s| inb(s.x as f64, s.y as f64) && visible(s.x as f64, s.y as f64))
        .count();
    if total == 0 {
        return (0.0, 0);
    }
    let pr = correspond(ref_stars, target_stars, map, 2.0);
    let hit = pr.iter().filter(|p| inb(p.px, p.py) && visible(p.px, p.py)).count();
    ((hit as f64) / (total as f64), total)
}

/// 细局部场: 节点网格 (nx×ny) 上的位移矢量, 双线性插值, 边缘钳制。
#[derive(Debug, Clone)]
pub struct FineField {
    pub nx: usize,
    pub ny: usize,
    pub vx: Vec<f64>,
    pub vy: Vec<f64>,
}

impl FineField {
    pub fn sample(&self, x: f64, y: f64, w: i32, h: i32) -> (f64, f64) {
        let fx = (x / (w as f64) * ((self.nx - 1) as f64)).clamp(0.0, (self.nx - 1) as f64);
        let fy = (y / (h as f64) * ((self.ny - 1) as f64)).clamp(0.0, (self.ny - 1) as f64);
        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(self.nx - 1);
        let y1 = (y0 + 1).min(self.ny - 1);
        let tx = fx - x0 as f64;
        let ty = fy - y0 as f64;
        let i = |gx: usize, gy: usize| gy * self.nx + gx;
        let b = |v: &Vec<f64>| {
            (v[i(x0, y0)] * (1.0 - tx) + v[i(x1, y0)] * tx) * (1.0 - ty)
                + (v[i(x0, y1)] * (1.0 - tx) + v[i(x1, y1)] * tx) * ty
        };
        (b(&self.vx), b(&self.vy))
    }
}

/// 由残差矢量 (目标−预测) 建细场: 每个节点做高斯加权的局部线性回归
/// (带岭项, 两遍 Huber 重加权), 边缘节点不会像局部均值那样被拉向内部。
fn build_fine_field(map: &PtMap, pairs: &[Pair], w: i32, h: i32) -> Option<FineField> {
    const NX: usize = 13;
    const NY: usize = 17;
    const SIG: f64 = 230.0;
    let mut pts: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(pairs.len());
    for p in pairs {
        let (qx, qy) = map.apply(p.px, p.py);
        let (dx, dy) = (p.qx - qx, p.qy - qy);
        if dx.hypot(dy) <= 6.0 {
            pts.push((p.px, p.py, dx, dy));
        }
    }
    if pts.len() < 150 {
        return None;
    }
    let mut vx = vec![0.0f64; NX * NY];
    let mut vy = vec![0.0f64; NX * NY];
    for j in 0..NY {
        for i in 0..NX {
            let cx = (i as f64) / ((NX - 1) as f64) * (w as f64);
            let cy = (j as f64) / ((NY - 1) as f64) * (h as f64);
            let near: Vec<(f64, f64, f64, f64, f64)> = pts
                .iter()
                .filter_map(|&(px, py, dx, dy)| {
                    let (u, v) = ((px - cx) / SIG, (py - cy) / SIG);
                    let d2 = u * u + v * v;
                    if d2 > 9.0 { None } else { Some((u, v, dx, dy, (-0.5 * d2).exp())) }
                })
                .collect();
            let sw: f64 = near.iter().map(|n| n.4).sum();
            if sw < 6.0 {
                continue; // 证据不足: 不校正
            }
            let mut res = [0.0f64; 2];
            for comp in 0..2 {
                let mut hub: Vec<f64> = vec![1.0; near.len()];
                let mut val = 0.0;
                for _pass in 0..2 {
                    let mut a = [[0.0f64; 3]; 3];
                    let mut b = [0.0f64; 3];
                    for (k, n) in near.iter().enumerate() {
                        let wt = n.4 * hub[k];
                        let phi = [1.0, n.0, n.1];
                        let y = if comp == 0 { n.2 } else { n.3 };
                        for r in 0..3 {
                            b[r] += wt * phi[r] * y;
                            for c in 0..3 {
                                a[r][c] += wt * phi[r] * phi[c];
                            }
                        }
                    }
                    a[1][1] += 2.0;
                    a[2][2] += 2.0;
                    a[0][0] += 1e-6;
                    let sol = match solve_n(&a.iter().map(|r| r.to_vec()).collect::<Vec<_>>(), &b.to_vec()) {
                        Some(s) => s,
                        None => break,
                    };
                    val = sol[0];
                    for (k, n) in near.iter().enumerate() {
                        let y = if comp == 0 { n.2 } else { n.3 };
                        let r = (y - (sol[0] + sol[1] * n.0 + sol[2] * n.1)).abs();
                        hub[k] = 1.0 / (r / 0.6).max(1.0);
                    }
                }
                res[comp] = val;
            }
            let m = res[0].hypot(res[1]);
            let sc = if m > 6.0 { 6.0 / m } else { 1.0 };
            vx[j * NX + i] = res[0] * sc;
            vy[j * NX + i] = res[1] * sc;
        }
    }
    Some(FineField { nx: NX, ny: NY, vx, vy })
}

/// 由拟合集对应点对构建 4x4 中位残差矢量场 (逐格分量中位 -> 3x3 平滑
/// -> 幅值钳制 6px)。有向残差 = 目标位置 - 当前模型预测位置。空格用
/// 有效邻格均值填充; 有效格 < 6 时放弃 (返回 None)。
fn build_corr_grid(map: &PtMap, pairs: &[Pair], w: i32, h: i32) -> Option<CorrGrid> {
    let cw = (w as f64) / 4.0;
    let ch = (h as f64) / 4.0;
    let mut xs: [Vec<f64>; 16] = Default::default();
    let mut ys: [Vec<f64>; 16] = Default::default();
    for p in pairs {
        let gx = (((p.px / cw) as i32).clamp(0, 3)) as usize;
        let gy = (((p.py / ch) as i32).clamp(0, 3)) as usize;
        let (qx, qy) = map.apply(p.px, p.py);
        xs[gy * 4 + gx].push(p.qx - qx);
        ys[gy * 4 + gx].push(p.qy - qy);
    }
    let mut vx = [f64::NAN; 16];
    let mut vy = [f64::NAN; 16];
    let mut nvalid = 0;
    for i in 0..16 {
        if xs[i].len() >= 8 {
            vx[i] = median(&xs[i]);
            vy[i] = median(&ys[i]);
            nvalid += 1;
        }
    }
    if nvalid < 6 {
        return None;
    }
    // 空格填充: 有效邻格均值 (无有效邻格则 0)
    for gy in 0..4 {
        for gx in 0..4 {
            let i = gy * 4 + gx;
            if vx[i].is_nan() {
                let (mut sx, mut sy, mut n) = (0.0, 0.0, 0);
                for ddy in -1..=1 {
                    for ddx in -1..=1 {
                        let (nx, ny) = (gx as i32 + ddx, gy as i32 + ddy);
                        if nx < 0 || ny < 0 || nx >= 4 || ny >= 4 {
                            continue;
                        }
                        let j = (ny * 4 + nx) as usize;
                        if !vx[j].is_nan() {
                            sx += vx[j];
                            sy += vy[j];
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    vx[i] = sx / (n as f64);
                    vy[i] = sy / (n as f64);
                } else {
                    vx[i] = 0.0;
                    vy[i] = 0.0;
                }
            }
        }
    }
    // 一遍 3x3 平滑 (0.5 自身 + 0.5 邻居均值, 与粗网格拉平同式)
    let (mut ox, mut oy) = ([0f64; 16], [0f64; 16]);
    for gy in 0..4i32 {
        for gx in 0..4i32 {
            let i = (gy * 4 + gx) as usize;
            let (mut sx, mut sy, mut n) = (0.0, 0.0, 0);
            for ddy in -1..=1 {
                for ddx in -1..=1 {
                    if ddx == 0 && ddy == 0 {
                        continue;
                    }
                    let (nx, ny) = (gx + ddx, gy + ddy);
                    if nx < 0 || ny < 0 || nx >= 4 || ny >= 4 {
                        continue;
                    }
                    let j = (ny * 4 + nx) as usize;
                    sx += vx[j];
                    sy += vy[j];
                    n += 1;
                }
            }
            let (mx, my) = if n > 0 { (sx / (n as f64), sy / (n as f64)) } else { (vx[i], vy[i]) };
            ox[i] = 0.5 * vx[i] + 0.5 * mx;
            oy[i] = 0.5 * vy[i] + 0.5 * my;
        }
    }
    // 幅值钳制 (对应半径 4px 建场, 留 1.5 倍余量)
    for i in 0..16 {
        let m = (ox[i] * ox[i] + oy[i] * oy[i]).sqrt();
        if m > 6.0 {
            ox[i] *= 6.0 / m;
            oy[i] *= 6.0 / m;
        }
    }
    Some(CorrGrid { vx: ox, vy: oy })
}

fn sub_list(l: &[Star], from: i32, to: i32) -> &[Star] {
    let from = from.max(0).min(l.len() as i32);
    let to = to.max(from).min(l.len() as i32);
    &l[from as usize..to as usize]
}

fn scale_ok(m: &[[f64; 3]; 2]) -> bool {
    let sx = (m[0][0] * m[0][0] + m[1][0] * m[1][0]).sqrt();
    let sy = (m[0][1] * m[0][1] + m[1][1] * m[1][1]).sqrt();
    sx >= 0.90 && sx <= 1.10 && sy >= 0.90 && sy <= 1.10
}

fn grid_key(x: f64, y: f64, cell: i32) -> i64 {
    let gx = (x / (cell as f64)) as i32;
    let gy = (y / (cell as f64)) as i32;
    ((gx as i64) << 32) | ((gy as i64) & 0xffffffff)
}

pub fn correspond(ref_stars: &[Star], target_stars: &[Star], model: &PtMap, radius: f64) -> Vec<Pair> {
    const CELL: i32 = 8;
    let mut grid: HashMap<i64, Vec<i32>> = HashMap::new();
    for i in 0..target_stars.len() {
        let s = &target_stars[i];
        grid.entry(grid_key(s.x as f64, s.y as f64, CELL))
            .or_default()
            .push(i as i32);
    }
    let span = (radius / (CELL as f64)).ceil() as i32;
    let mut cand: Vec<Pair> = Vec::new();
    for ri in 0..ref_stars.len() {
        let rs = &ref_stars[ri];
        let pred = model.apply(rs.x as f64, rs.y as f64);
        let gx = (pred.0 / (CELL as f64)) as i32;
        let gy = (pred.1 / (CELL as f64)) as i32;
        let mut best_d2 = radius * radius;
        let mut best_idx = -1i32;
        for dx in -span..=span {
            for dy in -span..=span {
                let key = (((gx + dx) as i64) << 32) | (((gy + dy) as i64) & 0xffffffff);
                if let Some(bucket) = grid.get(&key) {
                    for &ti in bucket {
                        let ts = &target_stars[ti as usize];
                        let ddx = (ts.x as f64) - pred.0;
                        let ddy = (ts.y as f64) - pred.1;
                        let d2 = ddx * ddx + ddy * ddy;
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_idx = ti;
                        }
                    }
                }
            }
        }
        if best_idx >= 0 {
            let ts = &target_stars[best_idx as usize];
            cand.push(Pair {
                px: rs.x as f64,
                py: rs.y as f64,
                qx: ts.x as f64,
                qy: ts.y as f64,
                value: rs.value as f64,
                ref_idx: ri as i32,
                target_idx: best_idx,
                dist: best_d2.sqrt(),
            });
        }
    }
    cand.sort_by(|a, b| a.dist.total_cmp(&b.dist));
    let mut used_r = vec![false; ref_stars.len()];
    let mut used_t = vec![false; target_stars.len()];
    let mut out = Vec::new();
    for p in cand {
        if used_r[p.ref_idx as usize] || used_t[p.target_idx as usize] {
            continue;
        }
        used_r[p.ref_idx as usize] = true;
        used_t[p.target_idx as usize] = true;
        out.push(p);
    }
    out
}

pub fn correspond_mutual(
    ref_stars: &[Star],
    target_stars: &[Star],
    model: &PtMap,
    radius: f64,
) -> Vec<Pair> {
    let fwd = correspond(ref_stars, target_stars, model, radius);
    if fwd.is_empty() {
        return fwd;
    }
    const CELL: i32 = 8;
    let mut grid: HashMap<i64, Vec<i32>> = HashMap::new();
    let mut pred: Vec<(f64, f64)> = Vec::with_capacity(ref_stars.len());
    for i in 0..ref_stars.len() {
        let s = &ref_stars[i];
        let pr = model.apply(s.x as f64, s.y as f64);
        pred.push(pr);
        grid.entry(grid_key(pr.0, pr.1, CELL)).or_default().push(i as i32);
    }
    let span = (radius / (CELL as f64)).ceil() as i32;
    let mut back = vec![-1i32; target_stars.len()];
    for ti in 0..target_stars.len() {
        let ts = &target_stars[ti];
        let gx = ((ts.x as f64) / (CELL as f64)) as i32;
        let gy = ((ts.y as f64) / (CELL as f64)) as i32;
        let mut best_d2 = radius * radius;
        let mut best_idx = -1i32;
        for dx in -span..=span {
            for dy in -span..=span {
                let key = (((gx + dx) as i64) << 32) | (((gy + dy) as i64) & 0xffffffff);
                if let Some(bucket) = grid.get(&key) {
                    for &ri in bucket {
                        let ddx = pred[ri as usize].0 - (ts.x as f64);
                        let ddy = pred[ri as usize].1 - (ts.y as f64);
                        let d2 = ddx * ddx + ddy * ddy;
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_idx = ri;
                        }
                    }
                }
            }
        }
        back[ti] = best_idx;
    }
    fwd.into_iter()
        .filter(|p| back[p.target_idx as usize] == p.ref_idx)
        .collect()
}

/// 6x4 网格均衡: 每格保留参考星最亮的 PER_CELL 对 (格序按索引升序, 确定性)。
pub fn grid_balance(pairs: &[Pair], w: i32, h: i32) -> Vec<Pair> {
    let mut cells: std::collections::BTreeMap<i32, Vec<Pair>> = std::collections::BTreeMap::new();
    for p in pairs {
        let gx = (((p.px / ((w as f64) / (GRID_X as f64))) as i32).clamp(0, GRID_X - 1)) as i32;
        let gy = (((p.py / ((h as f64) / (GRID_Y as f64))) as i32).clamp(0, GRID_Y - 1)) as i32;
        cells.entry(gy * GRID_X + gx).or_default().push(*p);
    }
    let mut out = Vec::new();
    for (_, mut cell_pairs) in cells {
        cell_pairs.sort_by(|a, b| b.value.total_cmp(&a.value));
        let n = PER_CELL.min(cell_pairs.len());
        out.extend_from_slice(&cell_pairs[..n]);
    }
    out
}

fn robust_fit_affine(pairs: &[Pair]) -> Option<Fit> {
    let mut cur: Vec<Pair> = pairs.to_vec();
    for _ in 0..5 {
        let m = fit_affine_pairs(&cur)?;
        let map = affine_map(m);
        let res = residuals(&map, &cur);
        let thr = clip_threshold(&res);
        let next = filter_by_res(&cur, &res, thr);
        if next.len() == cur.len() || next.len() < MIN_PAIRS_REFINE {
            let inl = if next.len() >= MIN_PAIRS_REFINE { next } else { cur.clone() };
            let med = median(&residuals(&map, &inl));
            return Some(Fit {
                affine: Some(m),
                coef_x: Vec::new(),
                coef_y: Vec::new(),
                ncx: 0.0,
                ncy: 0.0,
                ns: 1.0,
                inliers: inl,
                median_residual: med,
            });
        }
        cur = next;
    }
    let m = fit_affine_pairs(&cur)?;
    let map = affine_map(m);
    let med = median(&residuals(&map, &cur));
    Some(Fit {
        affine: Some(m),
        coef_x: Vec::new(),
        coef_y: Vec::new(),
        ncx: 0.0,
        ncy: 0.0,
        ns: 1.0,
        inliers: cur,
        median_residual: med,
    })
}

fn robust_fit_quadratic(pairs: &[Pair], w: i32, h: i32) -> Option<Fit> {
    let ncx = (w as f64) / 2.0;
    let ncy = (h as f64) / 2.0;
    let ns = ((w.max(h)) as f64) / 2.0;
    let mut cur: Vec<Pair> = pairs.to_vec();
    for _ in 0..5 {
        let coef = fit_quadratic_pairs(&cur, ncx, ncy, ns)?;
        let map = poly_map(&coef[0], &coef[1], ncx, ncy, ns);
        let res = residuals(&map, &cur);
        let thr = clip_threshold(&res);
        let next = filter_by_res(&cur, &res, thr);
        if next.len() == cur.len() || next.len() < MIN_PAIRS_REFINE {
            let inl = if next.len() >= MIN_PAIRS_REFINE { next } else { cur.clone() };
            let med = median(&residuals(&map, &inl));
            return Some(Fit {
                affine: None,
                coef_x: coef[0].to_vec(),
                coef_y: coef[1].to_vec(),
                ncx,
                ncy,
                ns,
                inliers: inl,
                median_residual: med,
            });
        }
        cur = next;
    }
    let coef = fit_quadratic_pairs(&cur, ncx, ncy, ns)?;
    let map = poly_map(&coef[0], &coef[1], ncx, ncy, ns);
    let med = median(&residuals(&map, &cur));
    Some(Fit {
        affine: None,
        coef_x: coef[0].to_vec(),
        coef_y: coef[1].to_vec(),
        ncx,
        ncy,
        ns,
        inliers: cur,
        median_residual: med,
    })
}

fn robust_fit_cubic(pairs: &[Pair], w: i32, h: i32) -> Option<Fit> {
    let ncx = (w as f64) / 2.0;
    let ncy = (h as f64) / 2.0;
    let ns = ((w.max(h)) as f64) / 2.0;
    let mut cur: Vec<Pair> = pairs.to_vec();
    for _ in 0..5 {
        let coef = fit_cubic_pairs(&cur, ncx, ncy, ns)?;
        let map = poly_map(&coef[0], &coef[1], ncx, ncy, ns);
        let res = residuals(&map, &cur);
        let thr = clip_threshold(&res);
        let next = filter_by_res(&cur, &res, thr);
        if next.len() == cur.len() || next.len() < MIN_PAIRS_REFINE {
            let inl = if next.len() >= MIN_PAIRS_REFINE { next } else { cur.clone() };
            let med = median(&residuals(&map, &inl));
            return Some(Fit {
                affine: None,
                coef_x: coef[0].to_vec(),
                coef_y: coef[1].to_vec(),
                ncx,
                ncy,
                ns,
                inliers: inl,
                median_residual: med,
            });
        }
        cur = next;
    }
    let coef = fit_cubic_pairs(&cur, ncx, ncy, ns)?;
    let map = poly_map(&coef[0], &coef[1], ncx, ncy, ns);
    let med = median(&residuals(&map, &cur));
    Some(Fit {
        affine: None,
        coef_x: coef[0].to_vec(),
        coef_y: coef[1].to_vec(),
        ncx,
        ncy,
        ns,
        inliers: cur,
        median_residual: med,
    })
}

pub fn residuals(map: &PtMap, pairs: &[Pair]) -> Vec<f64> {
    pairs
        .iter()
        .map(|p| {
            let q = map.apply(p.px, p.py);
            ((q.0 - p.qx) * (q.0 - p.qx) + (q.1 - p.qy) * (q.1 - p.qy)).sqrt()
        })
        .collect()
}

pub fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut a = v.to_vec();
    a.sort_by(|x, y| x.total_cmp(y));
    a[a.len() / 2]
}

// ================= v3.1 规划验收: 全星表校验 + 位移场健全性 =================
// 背景 (REPORT.md §17): 降级拟合只在少数内点上自洽, 自报残差 (内点口径)
// 对全场误差结构性失明。以下两组纯函数在变换被采用前独立复核:
// assess_transform 用候选变换预测全部参考星落点, 逐星找目标星最近邻 —
// 不依赖拟合内点, 错误盆地的变换在此现形; sanity_stats 只看映射本身的
// 位移场形态 (与最佳相似变换的偏离 / 雅可比行列式范围), 拦截发散的
// 高阶多项式。阈值由 25 帧样本校准 (健康/中毒两群之间的空档, 见 §18)。

/// 验收门阈值 (校准表见 REPORT.md §18; 健康/中毒两群的实测空档:
/// nn_med ≤0.94 vs ≥15.6, frac2 ≥0.78 vs ≤0.26, 星对比 ≥0.67 vs ≤0.33,
/// 自报残差 ≤0.83 vs ≥1.41, 三次系数 ≤6.5e-4 vs ≥3.7e-2)。
pub const ACCEPT_MAX_VAL_MEDIAN: f64 = 1.5; // 全星表最近邻中位误差上限 (px)
pub const ACCEPT_MIN_VAL_FRAC2: f64 = 0.60; // 最近邻 ≤2px 比例下限
pub const ACCEPT_MAX_RESID: f64 = 1.2; // 自报 (内点) 中位残差上限 (px)
pub const ACCEPT_MIN_PAIR_RATIO: f64 = 0.50; // 星对数 / min(参考,目标星数) 下限
pub const ACCEPT_MAX_CUBIC_COEF: f64 = 8.0e-3; // 三次项系数幅值上限 (归一化坐标)
pub const ACCEPT_MAX_SIM_DEV: f64 = 250.0; // 与最佳相似变换的最大偏离 (px, 仅灾难兜底:
                                            // 健康变换本身因真实畸变可达 ~116px, 不作判别腿)
pub const ACCEPT_MIN_DET: f64 = 0.80; // 雅可比行列式下限 (健康实测 ≥0.842)
pub const ACCEPT_MAX_DET: f64 = 1.25; // 雅可比行列式上限 (健康实测 ≤1.190)

/// 放宽验收档 (第二档, 仅当首轮对齐有效帧不足一半时由 linear 层开启,
/// 见 stack_aligned_inner 对齐相位)。背景: 大画布 (如 6064px 相机 RAW)
/// 上星点在 2048px 代理图上检测, 质心噪声按画布/代理比放大; 大光圈
/// 饱和星的连通域面积在帧间跳变 (单像素域被 min_area 拒), 约四成
/// 检出星帧间无对应 (Farm Drill NEF 实测: 180 星/帧, 全星表最近邻
/// 中位 1.3~2.1px、2px 命中 50~56%, 拟合本身有 ~98 对内点)。
/// 首轮门 (1.5px/60%/1.2px) 会把整组判死。放宽档仍远离毒化校准
/// (nn_med ≥15.6、frac2 ≤0.26、星对比 ≤0.33): 中位 ≤2.5px、
/// 命中 ≥45%、残差 ≤2.0px, 星对比下限 50% 不放宽。
/// 全局开关而非 thread_local: align_batch 并行线程须同档。
static ACCEPT_RELAXED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_accept_relaxed(v: bool) {
    ACCEPT_RELAXED.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// 放宽验收档 RAII 守卫 (残留审计第2项): 构造置 true, Drop
/// 恢复 false; panic/取消 unwind 时也恢复, 不残留放宽档串到
/// 同进程下一趟。
pub struct AcceptRelaxedGuard;

impl AcceptRelaxedGuard {
    pub fn new() -> Self {
        set_accept_relaxed(true);
        AcceptRelaxedGuard
    }
}

impl Drop for AcceptRelaxedGuard {
    fn drop(&mut self) {
        set_accept_relaxed(false);
    }
}

pub fn accept_relaxed() -> bool {
    ACCEPT_RELAXED.load(std::sync::atomic::Ordering::Relaxed)
}

/// 当前档的 (全星表最近邻中位上限, 2px 命中率下限, 中位残差上限)。
fn accept_limits() -> (f64, f64, f64) {
    if accept_relaxed() {
        (2.5, 0.45, 2.0)
    } else {
        (ACCEPT_MAX_VAL_MEDIAN, ACCEPT_MIN_VAL_FRAC2, ACCEPT_MAX_RESID)
    }
}

/// 全星表校验统计。
#[derive(Debug, Clone, Copy)]
pub struct Assessment {
    /// 参与校验的参考星数 (预测落点在目标帧内)。
    pub n_eval: i32,
    /// 预测落点在目标帧外的参考星占比。
    pub oob_frac: f64,
    /// 最近邻距离中位 (px); 无匹配者记为搜索半径。
    pub nn_median: f64,
    /// 最近邻距离 ≤2px 的比例 (分母 = n_eval)。
    pub frac_le2: f64,
    /// 最近邻距离 ≤3px 的比例。
    pub frac_le3: f64,
}

const ASSESS_RADIUS: f64 = 20.0;

/// 分区对齐残差: 把参考星表经 `tf` 映射到目标帧, 取 ≤ASSESS_RADIUS 内最近目标星的
/// 距离, 按 nx×ny 网格 (行主序, 上→下) 取每格中位数; 样本 < 8 的格记 NaN。
/// 用于诊断"边缘星点被拉长": 整体中位残差看不出边缘/四角的系统误差。
pub fn region_residuals(
    ref_stars: &[Star],
    target_stars: &[Star],
    tf: &Transform,
    w: i32,
    h: i32,
    nx: i32,
    ny: i32,
) -> Vec<f64> {
    const CELL: i32 = 8;
    let mut grid: HashMap<i64, Vec<i32>> = HashMap::new();
    for (i, s) in target_stars.iter().enumerate() {
        grid.entry(grid_key(s.x as f64, s.y as f64, CELL)).or_default().push(i as i32);
    }
    let span = (ASSESS_RADIUS / CELL as f64).ceil() as i32;
    let mut cells: Vec<Vec<f64>> = vec![Vec::new(); (nx * ny) as usize];
    for rs in ref_stars {
        let pred = tf.map(rs.x as f64, rs.y as f64);
        if pred.0 < 0.0 || pred.1 < 0.0 || pred.0 >= w as f64 || pred.1 >= h as f64 {
            continue;
        }
        let gx = (pred.0 / CELL as f64) as i32;
        let gy = (pred.1 / CELL as f64) as i32;
        let mut best_d2 = ASSESS_RADIUS * ASSESS_RADIUS;
        for dx in -span..=span {
            for dy in -span..=span {
                let key = (((gx + dx) as i64) << 32) | (((gy + dy) as i64) & 0xffffffff);
                if let Some(bucket) = grid.get(&key) {
                    for &ti in bucket {
                        let ts = &target_stars[ti as usize];
                        let ddx = ts.x as f64 - pred.0;
                        let ddy = ts.y as f64 - pred.1;
                        let d2 = ddx * ddx + ddy * ddy;
                        if d2 < best_d2 {
                            best_d2 = d2;
                        }
                    }
                }
            }
        }
        // 用参考星自身的位置分格 (同一颗星在所有帧里落同一格, 帧间可比)
        let cx = (((rs.x as f64) / w as f64) * nx as f64).floor().clamp(0.0, (nx - 1) as f64) as i32;
        let cy = (((rs.y as f64) / h as f64) * ny as f64).floor().clamp(0.0, (ny - 1) as f64) as i32;
        if best_d2 < ASSESS_RADIUS * ASSESS_RADIUS {
            cells[(cy * nx + cx) as usize].push(best_d2.sqrt());
        }
    }
    cells
        .into_iter()
        .map(|mut v| {
            if v.len() < 8 {
                return f64::NAN;
            }
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() / 2]
        })
        .collect()
}

/// 对全部参考星: 用 map 预测落点, 在目标星表中找最近邻 (网格搜索,
/// 半径上限 ASSESS_RADIUS)。落点出界的星不计入 (已转出画面)。
pub fn assess_transform(
    ref_stars: &[Star],
    target_stars: &[Star],
    map: &PtMap,
    w: i32,
    h: i32,
) -> Assessment {
    const CELL: i32 = 8;
    let mut grid: HashMap<i64, Vec<i32>> = HashMap::new();
    for i in 0..target_stars.len() {
        let s = &target_stars[i];
        grid.entry(grid_key(s.x as f64, s.y as f64, CELL))
            .or_default()
            .push(i as i32);
    }
    let span = (ASSESS_RADIUS / CELL as f64).ceil() as i32;
    // 只评估最亮的 400 颗参考星: JPG/伽马提亮后检测星数可达数千, 其中大半
    // 是不可重复的暗星/伪影 (Small Tree JPG 实测: 全星表 2px 命中 53~58%,
    // 最亮 400 颗 78~85%), 全星表口径会把正确拟合误杀在 60% 门下。
    // 错误变换下亮星同样找不到对应, 判别力不降 (毒化校准 frac2 ≤0.26)。
    let mut order: Vec<usize> = (0..ref_stars.len()).collect();
    if order.len() > 400 {
        order.sort_by(|&a, &b| ref_stars[b].peak.total_cmp(&ref_stars[a].peak));
        order.truncate(400);
    }
    let mut dists: Vec<f64> = Vec::with_capacity(order.len());
    let mut oob = 0i32;
    for &ri in &order {
        let rs = &ref_stars[ri];
        let pred = map.apply(rs.x as f64, rs.y as f64);
        if pred.0 < 0.0 || pred.1 < 0.0 || pred.0 >= w as f64 || pred.1 >= h as f64 {
            oob += 1;
            continue;
        }
        let gx = (pred.0 / CELL as f64) as i32;
        let gy = (pred.1 / CELL as f64) as i32;
        let mut best_d2 = ASSESS_RADIUS * ASSESS_RADIUS;
        for dx in -span..=span {
            for dy in -span..=span {
                let key = (((gx + dx) as i64) << 32) | (((gy + dy) as i64) & 0xffffffff);
                if let Some(bucket) = grid.get(&key) {
                    for &ti in bucket {
                        let ts = &target_stars[ti as usize];
                        let ddx = ts.x as f64 - pred.0;
                        let ddy = ts.y as f64 - pred.1;
                        let d2 = ddx * ddx + ddy * ddy;
                        if d2 < best_d2 {
                            best_d2 = d2;
                        }
                    }
                }
            }
        }
        dists.push(best_d2.sqrt());
    }
    let n_eval = dists.len() as i32;
    let total = order.len() as i32;
    let (mut le2, mut le3) = (0i32, 0i32);
    for d in &dists {
        if *d <= 2.0 {
            le2 += 1;
        }
        if *d <= 3.0 {
            le3 += 1;
        }
    }
    Assessment {
        n_eval,
        oob_frac: if total > 0 {
            oob as f64 / total as f64
        } else {
            0.0
        },
        nn_median: median(&dists),
        frac_le2: if n_eval > 0 {
            le2 as f64 / n_eval as f64
        } else {
            0.0
        },
        frac_le3: if n_eval > 0 {
            le3 as f64 / n_eval as f64
        } else {
            0.0
        },
    }
}

/// 位移场健全性统计 (只依赖映射本身)。
#[derive(Debug, Clone, Copy)]
pub struct Sanity {
    /// 采样网格上 |T(p) − S(p)| 最大值, S = 对 T 采样做最佳相似拟合。
    pub sim_dev_max: f64,
    /// 同上 RMS。
    pub sim_dev_rms: f64,
    /// 数值雅可比行列式最小/最大值 (9×9 内点采样)。
    pub det_min: f64,
    pub det_max: f64,
    /// 雅可比与相似雅可比的最大 Frobenius 偏离。
    pub jac_dev_max: f64,
}

pub fn sanity_stats(map: &PtMap, w: i32, h: i32) -> Sanity {
    // 17×17 采样 (格中心), 对采样做 Umeyama 相似拟合 (正旋转+等比缩放)。
    let n = 17usize;
    let mut src: Vec<(f64, f64)> = Vec::with_capacity(n * n);
    let mut dst: Vec<(f64, f64)> = Vec::with_capacity(n * n);
    for iy in 0..n {
        for ix in 0..n {
            let x = (ix as f64 + 0.5) * w as f64 / n as f64;
            let y = (iy as f64 + 0.5) * h as f64 / n as f64;
            src.push((x, y));
            dst.push(map.apply(x, y));
        }
    }
    let m = src.len() as f64;
    let (mut cx, mut cy, mut qx, mut qy) = (0.0, 0.0, 0.0, 0.0);
    for i in 0..src.len() {
        cx += src[i].0;
        cy += src[i].1;
        qx += dst[i].0;
        qy += dst[i].1;
    }
    cx /= m;
    cy /= m;
    qx /= m;
    qy /= m;
    let (mut sxx, mut sxy, mut var) = (0.0, 0.0, 0.0);
    for i in 0..src.len() {
        let (ax, ay) = (src[i].0 - cx, src[i].1 - cy);
        let (bx, by) = (dst[i].0 - qx, dst[i].1 - qy);
        sxx += ax * bx + ay * by;
        sxy += ax * by - ay * bx;
        var += ax * ax + ay * ay;
    }
    let norm = (sxx * sxx + sxy * sxy).sqrt();
    let (ca, cb) = if norm > 0.0 {
        (sxx / norm, sxy / norm)
    } else {
        (1.0, 0.0)
    };
    let scale = if var > 0.0 { norm / var } else { 1.0 };
    let sim = |x: f64, y: f64| -> (f64, f64) {
        let (ax, ay) = (x - cx, y - cy);
        (
            scale * (ca * ax - cb * ay) + qx,
            scale * (cb * ax + ca * ay) + qy,
        )
    };
    let mut dev_max = 0.0f64;
    let mut dev_se = 0.0f64;
    for i in 0..src.len() {
        let s = sim(src[i].0, src[i].1);
        let d = ((dst[i].0 - s.0).powi(2) + (dst[i].1 - s.1).powi(2)).sqrt();
        dev_max = dev_max.max(d);
        dev_se += d * d;
    }
    // 数值雅可比 (中心差分, 步长 8px, 9×9 内点)。
    let js = [[scale * ca, -scale * cb], [scale * cb, scale * ca]];
    let step = 8.0f64;
    let mut det_min = f64::INFINITY;
    let mut det_max = f64::NEG_INFINITY;
    let mut jac_dev = 0.0f64;
    for iy in 0..9 {
        for ix in 0..9 {
            let x = (ix as f64 + 0.5) * w as f64 / 9.0;
            let y = (iy as f64 + 0.5) * h as f64 / 9.0;
            if x < step || y < step || x > w as f64 - step || y > h as f64 - step {
                continue;
            }
            let axp = map.apply(x + step, y);
            let axm = map.apply(x - step, y);
            let ayp = map.apply(x, y + step);
            let aym = map.apply(x, y - step);
            let j00 = (axp.0 - axm.0) / (2.0 * step);
            let j01 = (ayp.0 - aym.0) / (2.0 * step);
            let j10 = (axp.1 - axm.1) / (2.0 * step);
            let j11 = (ayp.1 - aym.1) / (2.0 * step);
            let det = j00 * j11 - j01 * j10;
            det_min = det_min.min(det);
            det_max = det_max.max(det);
            let dev = ((j00 - js[0][0]).powi(2)
                + (j01 - js[0][1]).powi(2)
                + (j10 - js[1][0]).powi(2)
                + (j11 - js[1][1]).powi(2))
            .sqrt();
            jac_dev = jac_dev.max(dev);
        }
    }
    Sanity {
        sim_dev_max: dev_max,
        sim_dev_rms: (dev_se / m).sqrt(),
        det_min,
        det_max,
        jac_dev_max: jac_dev,
    }
}

/// 健全性判定 (纯映射形态): 行列式范围 + 相似偏离灾难兜底。
/// 注: jac_dev_max / sim_dev 在健康大旋转变换上与毒化三次拟合重叠
/// (校准表 §18), 只作诊断输出, 不作判别腿。
pub fn sanity_ok(s: &Sanity) -> bool {
    s.sim_dev_max <= ACCEPT_MAX_SIM_DEV && s.det_min >= ACCEPT_MIN_DET && s.det_max <= ACCEPT_MAX_DET
}

/// v67.4.7: 星表匹配证据压倒性时放宽雅可比行列式带。
/// 背景：长序列（95 帧 × 22 s ≈ 35 分钟，天极在画面外，视场转 ~9°）里，合法的地球自转变换
/// 在直线投影镜头下局部面积比会自然超出 0.80~1.25（主机合成复现：det 最大 1.251 恰好越线，
/// 但与参考星表的最近邻中位仅 0.2~0.3px、2px 命中率 ~95%）。毒化拟合的校准特征是
/// nn_med ≥ 15.6、frac2 ≤ 0.26（见上方校准表），与这里的强证据门（nn_med ≤ 1.5（即常规星表门）且
/// frac2 ≥ 0.60（与常规门一致；健康校准 ≥0.78、毒化 ≤0.26）且参与评估星数 ≥ 300）相差两个数量级，所以此时行列式只作灾难兜底。
/// 与相似变换偏离上限 (250px) 保持不变。
pub const SANITY_STRONG_MAX_NN_MEDIAN: f64 = 1.5;
pub const SANITY_STRONG_MIN_FRAC2: f64 = 0.60;
pub const SANITY_STRONG_MIN_EVAL: usize = 300;
pub const SANITY_STRONG_MIN_DET: f64 = 0.50;
pub const SANITY_STRONG_MAX_DET: f64 = 2.00;

pub fn sanity_ok_given_matches(s: &Sanity, a: &Assessment) -> bool {
    if sanity_ok(s) {
        return true;
    }
    a.n_eval as usize >= SANITY_STRONG_MIN_EVAL
        && a.nn_median.is_finite()
        && a.nn_median <= accept_limits().0
        && a.frac_le2.is_finite()
        && a.frac_le2 >= accept_limits().1
        && s.sim_dev_max <= ACCEPT_MAX_SIM_DEV
        && s.det_min >= SANITY_STRONG_MIN_DET
        && s.det_max <= SANITY_STRONG_MAX_DET
}

/// 阶段内使用的健全性判定：常规带直接通过；越线时用全星表校验作证据（见上）。
/// 只在常规带不过时才计算 `assess_transform`，常规路径零额外开销。
pub fn sanity_ok_for_map(map: &PtMap, ref_stars: &[Star], target_stars: &[Star], w: i32, h: i32) -> bool {
    let san = sanity_stats(map, w, h);
    if sanity_ok(&san) {
        return true;
    }
    let asm = assess_transform(ref_stars, target_stars, map, w, h);
    sanity_ok_given_matches(&san, &asm)
}

/// 三次项系数幅值健全性: 毒化三次拟合的系数比健康拟合大 ~50 倍 (§17.2)。
pub fn cubic_coef_ok(coef_x: &[f64], coef_y: &[f64]) -> bool {
    if coef_x.len() < 10 || coef_y.len() < 10 {
        return true;
    }
    let mut mx = 0.0f64;
    for i in 6..10 {
        mx = mx.max(coef_x[i].abs()).max(coef_y[i].abs());
    }
    mx <= ACCEPT_MAX_CUBIC_COEF
}

/// 全星表校验判定。n_eval 太小时 (星太少) 不下结论, 返回 true。
pub fn assessment_ok(a: &Assessment) -> bool {
    a.n_eval < 100
        || (a.nn_median <= accept_limits().0 && a.frac_le2 >= accept_limits().1)
}

/// 规划验收门: 候选变换被采用前必须全过。
/// ref_n/tgt_n 为对齐星表长度 (星对下限按比例, 见 §18 校准)。
pub fn accept_transform(tf: &Transform, ref_n: usize, tgt_n: usize) -> bool {
    transform_reject_reason(tf, ref_n, tgt_n).is_none()
}

/// 验收门的唯一实现: 通过返回 None, 否则返回"哪一道门、实测值多少、门限多少"。
/// `accept_transform` 只是它的布尔包装, 保证诊断文案与实际判定永远一致。
pub fn transform_reject_reason(tf: &Transform, ref_n: usize, tgt_n: usize) -> Option<String> {
    // NaN 与普通阈值比较会返回 false，不能让非有限拟合结果穿过验收门。
    if tf.pair_count <= 0 || !tf.median_residual.is_finite() || tf.median_residual < 0.0
        || tf.affine.iter().flatten().any(|v| !v.is_finite())
        || !tf.ns.is_finite() || tf.ns <= 0.0
        || !tf.ncx.is_finite() || !tf.ncy.is_finite() {
        return Some("拟合结果无效（无星对或含非有限数）".to_string());
    }
    if tf.poly && (tf.coef_x.is_empty() || tf.coef_y.is_empty()
        || tf.coef_x.iter().chain(tf.coef_y.iter()).any(|v| !v.is_finite())) {
        return Some("多项式系数无效".to_string());
    }
    let min_stars = ref_n.min(tgt_n) as f64;
    if (tf.pair_count as f64) < ACCEPT_MIN_PAIR_RATIO * min_stars {
        return Some(format!(
            "匹配星对 {} 对，不足较少一侧星数 {} 的 {:.0}%",
            tf.pair_count,
            min_stars as i64,
            ACCEPT_MIN_PAIR_RATIO * 100.0
        ));
    }
    if tf.median_residual > accept_limits().2 {
        return Some(format!(
            "拟合内点中位残差 {:.2}px，超过上限 {:.1}px",
            tf.median_residual, accept_limits().2
        ));
    }
    if tf.val_n < 0 {
        return Some("全星表校验数据无效".to_string());
    }
    if tf.val_n >= 100 {
        if !tf.val_median.is_finite() || !tf.val_frac2.is_finite()
            || tf.val_frac2 < 0.0 || tf.val_frac2 > 1.0
        {
            return Some("全星表校验结果无效".to_string());
        }
        if tf.val_median > accept_limits().0 {
            return Some(format!(
                "全星表最近邻中位误差 {:.2}px，超过上限 {:.1}px",
                tf.val_median, accept_limits().0
            ));
        }
        if tf.val_frac2 < accept_limits().1 {
            return Some(format!(
                "全星表 2px 内命中率 {:.0}%，低于下限 {:.0}%",
                tf.val_frac2 * 100.0,
                accept_limits().1 * 100.0
            ));
        }
    }
    if tf.cubic && !cubic_coef_ok(&tf.coef_x, &tf.coef_y) {
        return Some("三次项系数过大（疑似发散拟合）".to_string());
    }
    None
}

fn clip_threshold(res: &[f64]) -> f64 {
    let med = median(res);
    let dev: Vec<f64> = res.iter().map(|r| (r - med).abs()).collect();
    let mad = median(&dev);
    (med + 4.0 * 1.4826 * mad).max(0.5)
}

fn filter_by_res(pairs: &[Pair], res: &[f64], thr: f64) -> Vec<Pair> {
    // Keep this helper total even if a future caller supplies mismatched slices.
    // Non-finite residuals are never valid inliers.
    pairs
        .iter()
        .zip(res.iter())
        .filter_map(|(pair, &r)| if r.is_finite() && r <= thr { Some(*pair) } else { None })
        .collect()
}

fn fit_affine_pairs(pairs: &[Pair]) -> Option<[[f64; 3]; 2]> {
    let (mut sxx, mut sxy, mut sx, mut syy, mut sy) = (0f64, 0f64, 0f64, 0f64, 0f64);
    let (mut sx_x, mut sy_x, mut s_x, mut sx_y, mut sy_y, mut s_y) =
        (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for p in pairs {
        let (x, y, xx, yy) = (p.px, p.py, p.qx, p.qy);
        sxx += x * x;
        sxy += x * y;
        sx += x;
        syy += y * y;
        sy += y;
        sx_x += x * xx;
        sy_x += y * xx;
        s_x += xx;
        sx_y += x * yy;
        sy_y += y * yy;
        s_y += yy;
    }
    let a = [[sxx, sxy, sx], [sxy, syy, sy], [sx, sy, pairs.len() as f64]];
    let ux = solve3(&a, &[sx_x, sy_x, s_x])?;
    let uy = solve3(&a, &[sx_y, sy_y, s_y])?;
    Some([[ux[0], ux[1], ux[2]], [uy[0], uy[1], uy[2]]])
}

fn fit_quadratic_pairs(pairs: &[Pair], ncx: f64, ncy: f64, ns: f64) -> Option<[Vec<f64>; 2]> {
    let mut g = vec![vec![0f64; 6]; 6];
    let (mut bx, mut by) = ([0f64; 6], [0f64; 6]);
    for p in pairs {
        let u = (p.px - ncx) / ns;
        let v = (p.py - ncy) / ns;
        let phi = [1.0, u, v, u * u, u * v, v * v];
        let xx = (p.qx - ncx) / ns;
        let yy = (p.qy - ncy) / ns;
        for i in 0..6 {
            for j in 0..6 {
                g[i][j] += phi[i] * phi[j];
            }
            bx[i] += phi[i] * xx;
            by[i] += phi[i] * yy;
        }
    }
    let mut trace = 0.0;
    for i in 0..6 {
        trace += g[i][i];
    }
    for i in 0..6 {
        g[i][i] += 1e-9 * trace / 6.0 + 1e-12;
    }
    let cx = solve_n(&g, &bx)?;
    let cy = solve_n(&g, &by)?;
    Some([cx, cy])
}

fn fit_cubic_pairs(pairs: &[Pair], ncx: f64, ncy: f64, ns: f64) -> Option<[Vec<f64>; 2]> {
    if pairs.len() < MIN_PAIRS_REFINE {
        return None;
    }
    let mut ata = vec![vec![0f64; 10]; 10];
    let (mut atx, mut aty) = ([0f64; 10], [0f64; 10]);
    for p in pairs {
        let u = (p.px - ncx) / ns;
        let v = (p.py - ncy) / ns;
        let tu = (p.qx - ncx) / ns;
        let tv = (p.qy - ncy) / ns;
        let phi = [
            1.0,
            u,
            v,
            u * u,
            u * v,
            v * v,
            u * u * u,
            u * u * v,
            u * v * v,
            v * v * v,
        ];
        for i in 0..10 {
            for j in 0..10 {
                ata[i][j] += phi[i] * phi[j];
            }
            atx[i] += phi[i] * tu;
            aty[i] += phi[i] * tv;
        }
    }
    let mut trace = 0.0;
    for i in 0..10 {
        trace += ata[i][i];
    }
    let ridge = 1e-7 * trace / 10.0;
    for i in 0..10 {
        ata[i][i] += ridge;
    }
    let cx = solve_n(&ata, &atx)?;
    let cy = solve_n(&ata, &aty)?;
    Some([cx, cy])
}

/// 分环中位残差: [rn<0.5, 0.5–0.75, 0.75–0.9, >=0.9, 全部]; 空环 NaN。
pub fn ring_medians(map: &PtMap, pairs: &[Pair], w: i32, h: i32) -> [f64; 5] {
    let ncx = (w as f64) / 2.0;
    let ncy = (h as f64) / 2.0;
    let half_diag = 0.5 * ((w as f64) * (w as f64) + (h as f64) * (h as f64)).sqrt();
    let mut rings: [Vec<f64>; 5] = Default::default();
    for p in pairs {
        let q = map.apply(p.px, p.py);
        let res = ((q.0 - p.qx) * (q.0 - p.qx) + (q.1 - p.qy) * (q.1 - p.qy)).sqrt();
        let rn = (((p.px - ncx) * (p.px - ncx) + (p.py - ncy) * (p.py - ncy)).sqrt()) / half_diag;
        rings[4].push(res);
        if rn < 0.5 {
            rings[0].push(res);
        } else if rn < 0.75 {
            rings[1].push(res);
        } else if rn < 0.9 {
            rings[2].push(res);
        } else {
            rings[3].push(res);
        }
    }
    [
        median(&rings[0]),
        median(&rings[1]),
        median(&rings[2]),
        median(&rings[3]),
        median(&rings[4]),
    ]
}

/// 四角框中位残差与对数: [TL, TR, BL, BR] x [中位, 对数]。
pub fn corner_medians(map: &PtMap, pairs: &[Pair], w: i32, h: i32) -> [[f64; 2]; 4] {
    let mut corners: [Vec<f64>; 4] = Default::default();
    for p in pairs {
        let left = p.px < 0.2 * (w as f64);
        let right = p.px >= 0.8 * (w as f64);
        let top = p.py < 0.2 * (h as f64);
        let bot = p.py >= 0.8 * (h as f64);
        if !((left || right) && (top || bot)) {
            continue;
        }
        let q = map.apply(p.px, p.py);
        let res = ((q.0 - p.qx) * (q.0 - p.qx) + (q.1 - p.qy) * (q.1 - p.qy)).sqrt();
        if left && top {
            corners[0].push(res);
        } else if right && top {
            corners[1].push(res);
        } else if left {
            corners[2].push(res);
        } else {
            corners[3].push(res);
        }
    }
    let mut out = [[0f64; 2]; 4];
    for i in 0..4 {
        out[i] = [median(&corners[i]), corners[i].len() as f64];
    }
    out
}

// ================= warp =================

/// 仿射 warp (8 位 packed ARGB), 与 Java warp(int[],...,double[][]) 一致。
pub fn warp_affine(src: &[i32], w: i32, h: i32, m: &[[f64; 3]; 2]) -> Vec<i32> {
    let mut out = vec![0i32; (w * h) as usize];
    for y in 0..h {
        let base = (y * w) as usize;
        for x in 0..w {
            let sx = m[0][0] * (x as f64) + m[0][1] * (y as f64) + m[0][2];
            let sy = m[1][0] * (x as f64) + m[1][1] * (y as f64) + m[1][2];
            out[base + x as usize] = bilinear(src, w, h, sx, sy);
        }
    }
    out
}

/// 变换 warp (8 位 packed ARGB)。
pub fn warp_transform(src: &[i32], w: i32, h: i32, t: &Transform) -> Vec<i32> {
    let mut out = vec![0i32; (w * h) as usize];
    for y in 0..h {
        let base = (y * w) as usize;
        for x in 0..w {
            let s = t.map(x as f64, y as f64);
            out[base + x as usize] = bilinear(src, w, h, s.0, s.1);
        }
    }
    out
}

pub struct WarpResult {
    pub px: Vec<i32>,
    pub weight: Vec<f32>,
}

/// 带覆盖羽化的 warp (v1.5 口径)。
pub fn warp_feathered(src: &[i32], w: i32, h: i32, t: &Transform, feather_px: f32) -> WarpResult {
    let mut r = WarpResult {
        px: vec![0i32; (w * h) as usize],
        weight: vec![0f32; (w * h) as usize],
    };
    for y in 0..h {
        let base = (y * w) as usize;
        for x in 0..w {
            let s = t.map(x as f64, y as f64);
            let (sx, sy) = (s.0, s.1);
            let d = sx.min(sy).min((w - 1) as f64 - sx).min((h - 1) as f64 - sy);
            if d < -1.0 {
                continue;
            }
            r.weight[base + x as usize] = (d / (feather_px as f64)).clamp(0.0, 1.0) as f32;
            r.px[base + x as usize] = bilinear_renorm(src, w, h, sx, sy);
        }
    }
    r
}

fn bilinear_renorm(src: &[i32], w: i32, h: i32, fx: f64, fy: f64) -> i32 {
    let x1 = fx.floor() as i32;
    let y1 = fy.floor() as i32;
    let wx = fx - (x1 as f64);
    let wy = fy - (y1 as f64);
    let (mut r, mut g, mut b, mut wsum) = (0f64, 0f64, 0f64, 0f64);
    for dy in 0..=1 {
        let yy = y1 + dy;
        if yy < 0 || yy >= h {
            continue;
        }
        let wyy = if dy == 0 { 1.0 - wy } else { wy };
        for dx in 0..=1 {
            let xx = x1 + dx;
            if xx < 0 || xx >= w {
                continue;
            }
            let wgt = wyy * (if dx == 0 { 1.0 - wx } else { wx });
            if wgt == 0.0 {
                continue;
            }
            let p = src[(yy * w + xx) as usize];
            r += (((p >> 16) & 0xFF) as f64) * wgt;
            g += (((p >> 8) & 0xFF) as f64) * wgt;
            b += ((p & 0xFF) as f64) * wgt;
            wsum += wgt;
        }
    }
    if wsum <= 0.0 {
        return 0xFF000000u32 as i32;
    }
    let ri = (r / wsum).round() as i32;
    let gi = (g / wsum).round() as i32;
    let bi = (b / wsum).round() as i32;
    (0xFF000000u32 as i32) | (ri << 16) | (gi << 8) | bi
}

fn bilinear(src: &[i32], w: i32, h: i32, fx: f64, fy: f64) -> i32 {
    if fx < -1.0 || fy < -1.0 || fx > (w as f64) || fy > (h as f64) {
        return 0xFF000000u32 as i32;
    }
    let x1 = fx.floor() as i32;
    let y1 = fy.floor() as i32;
    let wx = fx - (x1 as f64);
    let wy = fy - (y1 as f64);
    let (mut r, mut g, mut b) = (0i32, 0i32, 0i32);
    for dy in 0..=1 {
        let yy = y1 + dy;
        if yy < 0 || yy >= h {
            continue;
        }
        let wyy = if dy == 0 { 1.0 - wy } else { wy };
        for dx in 0..=1 {
            let xx = x1 + dx;
            if xx < 0 || xx >= w {
                continue;
            }
            let wgt = wyy * (if dx == 0 { 1.0 - wx } else { wx });
            if wgt == 0.0 {
                continue;
            }
            let p = src[(yy * w + xx) as usize];
            r += (((p >> 16) & 0xFF) as f64 * wgt) as i32;
            g += (((p >> 8) & 0xFF) as f64 * wgt) as i32;
            b += ((p & 0xFF) as f64 * wgt) as i32;
        }
    }
    (0xFF000000u32 as i32) | (r << 16) | (g << 8) | b
}

// ---- 线性 float warp ----

pub struct WarpResultF {
    pub r: Vec<f32>,
    pub g: Option<Vec<f32>>,
    pub b: Option<Vec<f32>>,
    pub weight: Vec<f32>,
    pub y0: i32,
}

/// 线性域 float warp (整帧源), 输出行带 [y0,y1)。
#[allow(clippy::too_many_arguments)]
pub fn warp_band_f(
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    w: i32,
    h: i32,
    t: &Transform,
    feather_px: f32,
    y0: i32,
    y1: i32,
) -> WarpResultF {
    let bh = y1 - y0;
    let mut r = WarpResultF {
        r: vec![0f32; (bh * w) as usize],
        g: src_g.map(|_| vec![0f32; (bh * w) as usize]),
        b: src_b.map(|_| vec![0f32; (bh * w) as usize]),
        weight: vec![0f32; (bh * w) as usize],
        y0,
    };
    for y in y0..y1 {
        let base = ((y - y0) * w) as usize;
        for x in 0..w {
            let s = t.map(x as f64, y as f64);
            let (sx, sy) = (s.0, s.1);
            let d = sx.min(sy).min((w - 1) as f64 - sx).min((h - 1) as f64 - sy);
            if d < -1.0 {
                continue;
            }
            r.weight[base + x as usize] = (d / (feather_px as f64)).clamp(0.0, 1.0) as f32;
            bilinear_renorm_f(src_r, src_g, src_b, w, h, sx, sy, &mut r, base + x as usize);
        }
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn bilinear_renorm_f(
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    w: i32,
    h: i32,
    fx: f64,
    fy: f64,
    out: &mut WarpResultF,
    j: usize,
) {
    let x1 = fx.floor() as i32;
    let y1 = fy.floor() as i32;
    let wx = fx - (x1 as f64);
    let wy = fy - (y1 as f64);
    let (mut vr, mut vg, mut vb, mut wsum) = (0f64, 0f64, 0f64, 0f64);
    for dy in 0..=1 {
        let yy = y1 + dy;
        if yy < 0 || yy >= h {
            continue;
        }
        let wyy = if dy == 0 { 1.0 - wy } else { wy };
        for dx in 0..=1 {
            let xx = x1 + dx;
            if xx < 0 || xx >= w {
                continue;
            }
            let wgt = wyy * (if dx == 0 { 1.0 - wx } else { wx });
            if wgt == 0.0 {
                continue;
            }
            let q = (yy * w + xx) as usize;
            vr += (src_r[q] as f64) * wgt;
            if let Some(sg) = src_g {
                vg += (sg[q] as f64) * wgt;
            }
            if let Some(sb) = src_b {
                vb += (sb[q] as f64) * wgt;
            }
            wsum += wgt;
        }
    }
    if wsum <= 0.0 {
        return;
    }
    out.r[j] = (vr / wsum) as f32;
    if let Some(g) = &mut out.g {
        g[j] = (vg / wsum) as f32;
    }
    if let Some(b) = &mut out.b {
        b[j] = (vb / wsum) as f32;
    }
}

/// 子矩形源 warp: 源数组只含全图行 [src_y0, src_y0 + src_rows)。
#[allow(clippy::too_many_arguments)]
pub fn warp_band_sub_f(
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    src_y0: i32,
    w: i32,
    h: i32,
    t: &Transform,
    feather_px: f32,
    y0: i32,
    y1: i32,
) -> WarpResultF {
    let bh = y1 - y0;
    let mut r = WarpResultF {
        r: vec![0f32; (bh * w) as usize],
        g: src_g.map(|_| vec![0f32; (bh * w) as usize]),
        b: src_b.map(|_| vec![0f32; (bh * w) as usize]),
        weight: vec![0f32; (bh * w) as usize],
        y0,
    };
    let src_rows = (src_r.len() as i32) / w;
    for y in y0..y1 {
        let base = ((y - y0) * w) as usize;
        for x in 0..w {
            let s = t.map(x as f64, y as f64);
            let (sx, sy) = (s.0, s.1);
            let d = sx.min(sy).min((w - 1) as f64 - sx).min((h - 1) as f64 - sy);
            if d < -1.0 {
                continue;
            }
            r.weight[base + x as usize] = (d / (feather_px as f64)).clamp(0.0, 1.0) as f32;
            bilinear_renorm_sub_f(
                src_r, src_g, src_b, src_y0, src_rows, w, h, sx, sy, &mut r, base + x as usize,
            );
        }
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn bilinear_renorm_sub_f(
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    src_y0: i32,
    src_rows: i32,
    w: i32,
    h: i32,
    fx: f64,
    fy: f64,
    out: &mut WarpResultF,
    j: usize,
) {
    let x1 = fx.floor() as i32;
    let y1 = fy.floor() as i32;
    let wx = fx - (x1 as f64);
    let wy = fy - (y1 as f64);
    let (mut vr, mut vg, mut vb, mut wsum) = (0f64, 0f64, 0f64, 0f64);
    for dy in 0..=1 {
        let yy = y1 + dy;
        if yy < 0 || yy >= h {
            continue;
        }
        let ly = yy - src_y0;
        if ly < 0 || ly >= src_rows {
            continue;
        }
        let wyy = if dy == 0 { 1.0 - wy } else { wy };
        for dx in 0..=1 {
            let xx = x1 + dx;
            if xx < 0 || xx >= w {
                continue;
            }
            let wgt = wyy * (if dx == 0 { 1.0 - wx } else { wx });
            if wgt == 0.0 {
                continue;
            }
            let q = (ly * w + xx) as usize;
            vr += (src_r[q] as f64) * wgt;
            if let Some(sg) = src_g {
                vg += (sg[q] as f64) * wgt;
            }
            if let Some(sb) = src_b {
                vb += (sb[q] as f64) * wgt;
            }
            wsum += wgt;
        }
    }
    if wsum <= 0.0 {
        return;
    }
    out.r[j] = (vr / wsum) as f32;
    if let Some(g) = &mut out.g {
        g[j] = (vg / wsum) as f32;
    }
    if let Some(b) = &mut out.b {
        b[j] = (vb / wsum) as f32;
    }
}


// ======================================================================
// 重采样核三态 (审计 Phase2/3 第3项标定): bilinear / cubic / lanczos3
// ----------------------------------------------------------------------
// 图像本体 warp 的采样核; 门控/有效性等标志平面恒用双线性 (核的负瓣
// 会把 0/1 平面打出过冲, 语义不对)。抗振铃策略: cubic 钳在中心 2x2
// 邻域 [min,max] 内 (Siril clamping 思路,
// 现行基线不动); lanczos3 用非对称钳制 [min, max+0.25*(max-min)] —
// 合成 PSF 标定 (synth_psf.py) 显示严格钳制下两核峰值/FWHM 几乎
// 逐值相同 (峰值被中心邻域样本封顶, Lanczos 优势被钳掉), 非对称
// 钳制保留下冲封底 (无黑月牙) 的同时按局部动态范围放行峰值恢复,
// 平坦饱和区 max=min 时自动零过冲。边界抽头坐标钳到有效
// 范围 (复制边缘), 与 feather 权重配合影响可忽略。
// ======================================================================

/// 图像本体 warp 的重采样核。默认 Bilinear 与既有基线逐字节一致;
/// 深空档默认 Cubic 由 job 层策略决定 (见 job::lin_options)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResampleKernel {
    #[default]
    Bilinear,
    /// Catmull-Rom 双三次 (4x4 抽头)。
    Cubic,
    /// Lanczos-3 (6x6 抽头, a=3 窗 sinc), 中心 2x2 非对称抗振铃钳制。
    Lanczos3,
}

impl ResampleKernel {
    /// 稳定机器名 (spec/env/summary/result 共用, 不随文案改动)。
    pub fn name(self) -> &'static str {
        match self {
            ResampleKernel::Bilinear => "bilinear",
            ResampleKernel::Cubic => "cubic",
            ResampleKernel::Lanczos3 => "lanczos3",
        }
    }

    /// 解析 spec/env 值; 接受别名 lanczos/lanczos-3/catmull-rom/linear。
    /// 无法识别返回 None, 调用方必须明示回退, 不得静默当默认。
    pub fn parse(s: &str) -> Option<ResampleKernel> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bilinear" | "linear" | "0" => Some(ResampleKernel::Bilinear),
            "cubic" | "catmull-rom" | "catmull_rom" | "bicubic" | "1" => {
                Some(ResampleKernel::Cubic)
            }
            "lanczos3" | "lanczos-3" | "lanczos" | "2" => Some(ResampleKernel::Lanczos3),
            _ => None,
        }
    }
}

/// Lanczos-3 六抽头权重: 抽头位于 ix-2..=ix+3, t in [0,1) 为小数偏移。
/// w(d)=sinc(d)*sinc(d/3), |d|<3; 归一化使权重和恒为 1 (常数图精确)。
#[inline]
fn lanczos3_w(t: f64) -> [f64; 6] {
    // 三角恒等式降本: sin(pi*(t+2-k)) = (-1)^k sin(pi*t);
    // sin(pi*(t+2-k)/3) = sin(A-k*pi/3), A=pi*(t+2)/3, 用和角公式
    // + 预置 cos/sin(k*pi/3)。每轴只算 1 次 sin + 1 次 sin_cos,
    // 而非 12 次 sin (微基准: 逐抽头 sin 版慢 cubic 约 6 倍)。
    const COS_K: [f64; 6] = [1.0, 0.5, -0.5, -1.0, -0.5, 0.5];
    const SIN_K: [f64; 6] = [
        0.0,
        0.8660254037844386,
        0.8660254037844386,
        0.0,
        -0.8660254037844386,
        -0.8660254037844386,
    ];
    let pi = std::f64::consts::PI;
    let s1 = (pi * t).sin();
    let (sin_a, cos_a) = (pi * (t + 2.0) / 3.0).sin_cos();
    let mut w = [0f64; 6];
    let mut sum = 0f64;
    for k in 0..6 {
        // 采样点到抽头 k 的距离: sx-(ix-2+k) = t+2-k
        let d = t + 2.0 - k as f64;
        let v = if d.abs() < 1e-12 {
            1.0
        } else if d.abs() >= 3.0 {
            0.0
        } else {
            let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
            let sinc1 = sign * s1 / (pi * d);
            let sinc2 = (sin_a * COS_K[k] - cos_a * SIN_K[k]) / (pi * d / 3.0);
            sinc1 * sinc2
        };
        w[k] = v;
        sum += v;
    }
    if sum.abs() > 1e-12 {
        for v in w.iter_mut() {
            *v /= sum;
        }
    }
    w
}

/// Lanczos 非对称钳制的过冲放行比例 (合成标定 0.25; env
/// SF_LANCZOS_OVER 可覆盖做 A/B, 0 = 与 cubic 严格钳制同口径)。
fn lanczos_over() -> f64 {
    static V: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("SF_LANCZOS_OVER")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .unwrap_or(0.25)
    })
}

/// 对单个平面做 6x6 Lanczos-3 采样 (中心 2x2 非对称抗振铃钳位:
/// 下限 = 邻域 min 封底防黑月牙, 上限 = max + over*(max-min)。
/// `src` 只含全图行 [src_y0, src_y0 + src_rows)。
#[allow(clippy::too_many_arguments)]
#[inline]
fn lanczos3_plane_sub(
    src: &[f32],
    src_y0: i32,
    src_rows: i32,
    w: i32,
    h: i32,
    ix: i32,
    iy: i32,
    wxs: &[f64; 6],
    wys: &[f64; 6],
) -> f64 {
    let mut acc = 0f64;
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    for k in 0..6i32 {
        let yy = (iy - 2 + k).clamp(0, h - 1);
        let ly = (yy - src_y0).clamp(0, src_rows - 1);
        let row = (ly * w) as usize;
        let mut racc = 0f64;
        for i in 0..6i32 {
            let xx = (ix - 2 + i).clamp(0, w - 1);
            let v = src[row + xx as usize] as f64;
            racc += v * wxs[i as usize];
            // 中心 2x2 = 抽头下标 2,3 (ix, ix+1)
            if (k == 2 || k == 3) && (i == 2 || i == 3) {
                if v < lo {
                    lo = v;
                }
                if v > hi {
                    hi = v;
                }
            }
        }
        acc += racc * wys[k as usize];
    }
    if !(lo <= hi) || acc.is_nan() {
        return acc;
    }
    acc.clamp(lo, hi + lanczos_over() * (hi - lo))
}

/// 子矩形源 warp 的 Lanczos-3 版本: 接口/feather/布局与双线性版一致。
#[allow(clippy::too_many_arguments)]
pub fn warp_band_sub_f_lanczos3(
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    src_y0: i32,
    w: i32,
    h: i32,
    t: &Transform,
    feather_px: f32,
    y0: i32,
    y1: i32,
) -> WarpResultF {
    let bh = y1 - y0;
    let mut r = WarpResultF {
        r: vec![0f32; (bh * w) as usize],
        g: src_g.map(|_| vec![0f32; (bh * w) as usize]),
        b: src_b.map(|_| vec![0f32; (bh * w) as usize]),
        weight: vec![0f32; (bh * w) as usize],
        y0,
    };
    let src_rows = (src_r.len() as i32) / w;
    if src_rows <= 0 || h <= 0 {
        return r;
    }
    for y in y0..y1 {
        let base = ((y - y0) * w) as usize;
        for x in 0..w {
            let s = t.map(x as f64, y as f64);
            let (sx, sy) = (s.0, s.1);
            let d = sx.min(sy).min((w - 1) as f64 - sx).min((h - 1) as f64 - sy);
            if d < -1.0 {
                continue;
            }
            let j = base + x as usize;
            r.weight[j] = (d / (feather_px as f64)).clamp(0.0, 1.0) as f32;
            let ix = sx.floor() as i32;
            let iy = sy.floor() as i32;
            let wxs = lanczos3_w(sx - (ix as f64));
            let wys = lanczos3_w(sy - (iy as f64));
            r.r[j] = lanczos3_plane_sub(src_r, src_y0, src_rows, w, h, ix, iy, &wxs, &wys) as f32;
            if let (Some(sg), Some(og)) = (src_g, r.g.as_mut()) {
                og[j] = lanczos3_plane_sub(sg, src_y0, src_rows, w, h, ix, iy, &wxs, &wys) as f32;
            }
            if let (Some(sb), Some(ob)) = (src_b, r.b.as_mut()) {
                ob[j] = lanczos3_plane_sub(sb, src_y0, src_rows, w, h, ix, iy, &wxs, &wys) as f32;
            }
        }
    }
    r
}

/// 按核分发子矩形源 warp (图像本体专用; 标志平面请直调双线性版)。
#[allow(clippy::too_many_arguments)]
pub fn warp_band_sub_f_kernel(
    kernel: ResampleKernel,
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    src_y0: i32,
    w: i32,
    h: i32,
    t: &Transform,
    feather_px: f32,
    y0: i32,
    y1: i32,
) -> WarpResultF {
    match kernel {
        ResampleKernel::Bilinear => {
            warp_band_sub_f(src_r, src_g, src_b, src_y0, w, h, t, feather_px, y0, y1)
        }
        ResampleKernel::Cubic => {
            warp_band_sub_f_cubic(src_r, src_g, src_b, src_y0, w, h, t, feather_px, y0, y1)
        }
        ResampleKernel::Lanczos3 => {
            warp_band_sub_f_lanczos3(src_r, src_g, src_b, src_y0, w, h, t, feather_px, y0, y1)
        }
    }
}

// ======================================================================
// Catmull-Rom 双三次重采样 (LinOptions::interp_kernel=Cubic)
// ----------------------------------------------------------------------
// 动机: 双线性对每个采样点只用 2x2 邻域, 等价于一次低通, 多帧在随机亚
// 像素相位下叠加后星点 FWHM 明显展宽 (Siril/PixInsight/DSS 默认均为
// 双三次或 Lanczos)。Catmull-Rom 保持插值性 (通过采样点) 且权重和为 1。
// 防振铃: 结果钳在中心 2x2 邻域 [min,max] 内 (同 Siril 的 clamping 思路),
// 星点周围不会出现负值暗环, 也不会引入线性域之外的过冲。
// 边界: 抽头坐标钳到有效范围 (复制边缘); 与 feather 权重配合, 边缘样本
// 权重趋零, 影响可忽略。默认关闭, 不影响既有数值基线。
// ======================================================================

/// Catmull-Rom (a = -0.5) 四抽头权重, t ∈ [0,1) 为中心两点间的小数偏移。
#[inline]
fn catmull_rom_w(t: f64) -> [f64; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ]
}

/// 对单个平面做 4x4 Catmull-Rom 采样 (带中心 2x2 钳位)。
/// `src` 只含全图行 [src_y0, src_y0 + src_rows)。
#[allow(clippy::too_many_arguments)]
#[inline]
fn cubic_plane_sub(
    src: &[f32],
    src_y0: i32,
    src_rows: i32,
    w: i32,
    h: i32,
    ix: i32,
    iy: i32,
    wxs: &[f64; 4],
    wys: &[f64; 4],
) -> f64 {
    let mut acc = 0f64;
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    for k in 0..4i32 {
        let yy = (iy - 1 + k).clamp(0, h - 1);
        let ly = (yy - src_y0).clamp(0, src_rows - 1);
        let row = (ly * w) as usize;
        let mut racc = 0f64;
        for i in 0..4i32 {
            let xx = (ix - 1 + i).clamp(0, w - 1);
            let v = src[row + xx as usize] as f64;
            racc += v * wxs[i as usize];
            if (k == 1 || k == 2) && (i == 1 || i == 2) {
                if v < lo {
                    lo = v;
                }
                if v > hi {
                    hi = v;
                }
            }
        }
        acc += racc * wys[k as usize];
    }
    // 源含 NaN 时 lo/hi 保持初值 (lo > hi), f64::clamp 会 panic: 直接返回未钳位值
    if !(lo <= hi) || acc.is_nan() {
        return acc;
    }
    acc.clamp(lo, hi)
}

/// 子矩形源 warp 的双三次版本: 接口、feather 权重与输出布局与
/// `warp_band_sub_f` 完全一致, 仅图像采样核不同。
#[allow(clippy::too_many_arguments)]
pub fn warp_band_sub_f_cubic(
    src_r: &[f32],
    src_g: Option<&[f32]>,
    src_b: Option<&[f32]>,
    src_y0: i32,
    w: i32,
    h: i32,
    t: &Transform,
    feather_px: f32,
    y0: i32,
    y1: i32,
) -> WarpResultF {
    let bh = y1 - y0;
    let mut r = WarpResultF {
        r: vec![0f32; (bh * w) as usize],
        g: src_g.map(|_| vec![0f32; (bh * w) as usize]),
        b: src_b.map(|_| vec![0f32; (bh * w) as usize]),
        weight: vec![0f32; (bh * w) as usize],
        y0,
    };
    let src_rows = (src_r.len() as i32) / w;
    if src_rows <= 0 || h <= 0 {
        return r;
    }
    for y in y0..y1 {
        let base = ((y - y0) * w) as usize;
        for x in 0..w {
            let s = t.map(x as f64, y as f64);
            let (sx, sy) = (s.0, s.1);
            let d = sx.min(sy).min((w - 1) as f64 - sx).min((h - 1) as f64 - sy);
            if d < -1.0 {
                continue;
            }
            let j = base + x as usize;
            r.weight[j] = (d / (feather_px as f64)).clamp(0.0, 1.0) as f32;
            let ix = sx.floor() as i32;
            let iy = sy.floor() as i32;
            let wxs = catmull_rom_w(sx - (ix as f64));
            let wys = catmull_rom_w(sy - (iy as f64));
            r.r[j] = cubic_plane_sub(src_r, src_y0, src_rows, w, h, ix, iy, &wxs, &wys) as f32;
            if let (Some(sg), Some(og)) = (src_g, r.g.as_mut()) {
                og[j] = cubic_plane_sub(sg, src_y0, src_rows, w, h, ix, iy, &wxs, &wys) as f32;
            }
            if let (Some(sb), Some(ob)) = (src_b, r.b.as_mut()) {
                ob[j] = cubic_plane_sub(sb, src_y0, src_rows, w, h, ix, iy, &wxs, &wys) as f32;
            }
        }
    }
    r
}

#[cfg(test)]
mod cubic_tests {
    use super::*;

    #[test]
    fn residual_filter_handles_short_and_non_finite_residual_lists() {
        let pairs = vec![
            Pair { px: 0.0, py: 0.0, qx: 0.0, qy: 0.0, value: 1.0, ref_idx: 0, target_idx: 0, dist: 0.0 },
            Pair { px: 1.0, py: 1.0, qx: 1.0, qy: 1.0, value: 1.0, ref_idx: 1, target_idx: 1, dist: 0.0 },
            Pair { px: 2.0, py: 2.0, qx: 2.0, qy: 2.0, value: 1.0, ref_idx: 2, target_idx: 2, dist: 0.0 },
        ];
        let kept = filter_by_res(&pairs, &[0.2, f64::NAN], 0.5);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].ref_idx, 0);
        assert!(filter_by_res(&pairs, &[], 0.5).is_empty());
    }

    #[test]
    fn catmull_rom_weights_sum_to_one_and_interpolate() {
        for k in 0..=20 {
            let t = (k as f64) / 20.0;
            let w = catmull_rom_w(t);
            assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        let w0 = catmull_rom_w(0.0);
        assert!((w0[1] - 1.0).abs() < 1e-12 && w0[0].abs() < 1e-12 && w0[2].abs() < 1e-12);
    }

    #[test]
    fn cubic_is_exact_on_integer_grid_and_clamped_near_edges() {
        let (w, h) = (8, 8);
        let mut img = vec![0f32; (w * h) as usize];
        img[(3 * w + 4) as usize] = 100.0; // 单个亮点
        let wx = catmull_rom_w(0.0);
        let wy = catmull_rom_w(0.0);
        let v = cubic_plane_sub(&img, 0, h, w, h, 4, 3, &wx, &wy);
        assert!((v - 100.0).abs() < 1e-9);
        // 亮点旁的半像素位置: 结果不得为负 (防振铃钳位), 也不得超过 100
        let wx = catmull_rom_w(0.5);
        let v = cubic_plane_sub(&img, 0, h, w, h, 4, 3, &wx, &wy);
        assert!(v >= 0.0 && v <= 100.0);
        // 边角处不得越界 panic
        let _ = cubic_plane_sub(&img, 0, h, w, h, -3, -3, &wx, &wy);
        let _ = cubic_plane_sub(&img, 0, h, w, h, w + 2, h + 2, &wx, &wy);
    }

    #[test]
    fn lanczos3_weights_sum_to_one_interpolate_and_have_negative_lobes() {
        for k in 0..=20 {
            let t = (k as f64) / 20.0;
            let w = lanczos3_w(t);
            assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-12, "t={t}");
        }
        // t=0: 抽头下标 2 (ix 本身) 权重 1, 其余 0 (插值性)
        let w0 = lanczos3_w(0.0);
        assert!((w0[2] - 1.0).abs() < 1e-12);
        assert!(w0.iter().enumerate().all(|(i, v)| i == 2 || v.abs() < 1e-12));
        // 半像素: 必须有负瓣 (否则就不是 Lanczos, 锐度无从谈起)
        let wh = lanczos3_w(0.5);
        assert!(wh.iter().any(|v| *v < -0.01), "{wh:?}");
        // 中心两抽头权重高于 cubic 同位置 (更保像素尺度)
        let ch = catmull_rom_w(0.5);
        assert!(wh[2] > ch[1] && wh[3] > ch[2]);
    }

    #[test]
    fn lanczos3_constant_exact_and_antiringing_clamp() {
        let (w, h) = (16, 16);
        let img = vec![0.37f32; (w * h) as usize];
        let wx = lanczos3_w(0.31);
        let wy = lanczos3_w(0.77);
        let v = lanczos3_plane_sub(&img, 0, h, w, h, 7, 8, &wx, &wy);
        assert!((v - 0.37).abs() < 1e-6, "{v}");
        // 单亮点: 旁瓣位置不得为负 (黑月牙), 过冲不超 hi+0.25*(hi-lo)
        let mut img = vec![0f32; (w * h) as usize];
        img[(8 * w + 8) as usize] = 100.0;
        for (ix, iy, tx, ty) in [(8, 8, 0.5, 0.0), (7, 8, 0.5, 0.5), (9, 8, 0.25, 0.0), (6, 6, 0.5, 0.5)] {
            let v = lanczos3_plane_sub(&img, 0, h, w, h, ix, iy, &lanczos3_w(tx), &lanczos3_w(ty));
            assert!(v >= 0.0 && v <= 125.0, "({ix},{iy}) -> {v}");
        }
        // 阶跃边: 全程不出 [0,1] (无振铃过冲/下冲)
        let mut img = vec![0f32; (w * h) as usize];
        for y in 0..h {
            for x in 8..w {
                img[(y * w + x) as usize] = 1.0;
            }
        }
        for ix in 4..12 {
            for k in 0..10 {
                let t = k as f64 / 10.0;
                let v = lanczos3_plane_sub(&img, 0, h, w, h, ix, 8, &lanczos3_w(t), &lanczos3_w(0.0));
                assert!((0.0..=1.0).contains(&v), "ix={ix} t={t} v={v}");
            }
        }
        // 边角不 panic
        let _ = lanczos3_plane_sub(&img, 0, h, w, h, -3, -3, &wx, &wy);
        let _ = lanczos3_plane_sub(&img, 0, h, w, h, w + 2, h + 2, &wx, &wy);
    }

    #[test]
    fn resample_kernel_parse_and_name_roundtrip() {
        for k in [ResampleKernel::Bilinear, ResampleKernel::Cubic, ResampleKernel::Lanczos3] {
            assert_eq!(ResampleKernel::parse(k.name()), Some(k));
        }
        assert_eq!(ResampleKernel::parse(" Lanczos-3 "), Some(ResampleKernel::Lanczos3));
        assert_eq!(ResampleKernel::parse("bicubic"), Some(ResampleKernel::Cubic));
        assert_eq!(ResampleKernel::parse("sinc"), None);
        assert_eq!(ResampleKernel::default(), ResampleKernel::Bilinear);
    }


    /// 核耗时微基准 (手动跑: cargo test --release warp_kernel_timing -- --ignored --nocapture)
    #[test]
    #[ignore]
    fn warp_kernel_timing() {
        let (w, h) = (4000, 3000);
        let img: Vec<f32> = (0..(w * h) as usize)
            .map(|i| ((i >> 8) % 251) as f32 / 255.0)
            .collect();
        let tf = Transform::from_affine([[1.0, 0.0, 0.37], [0.0, 1.0, 0.61]]);
        for k in [ResampleKernel::Bilinear, ResampleKernel::Cubic, ResampleKernel::Lanczos3] {
            let mut best = f64::MAX;
            let mut acc = 0f64;
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                let r = warp_band_sub_f_kernel(k, &img, Some(&img), Some(&img), 0, w, h, &tf, 64.0, 0, h);
                best = best.min(t0.elapsed().as_secs_f64());
                acc += r.r[(w * h / 2) as usize] as f64;
            }
            println!("kernel={} warp_4000x3000x3ch_best={:.3}s acc={:.4}", k.name(), best, acc);
        }
    }

    #[test]
    fn warp_kernel_identity_transform_is_exact_for_all_kernels() {
        let (w, h) = (12, 10);
        let img: Vec<f32> = (0..w * h).map(|i| (i as f32) * 0.01).collect();
        let tf = Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        for k in [ResampleKernel::Bilinear, ResampleKernel::Cubic, ResampleKernel::Lanczos3] {
            let r = warp_band_sub_f_kernel(k, &img, None, None, 0, w, h, &tf, 64.0, 0, h);
            for (a, b) in r.r.iter().zip(img.iter()) {
                assert!((a - b).abs() < 1e-6, "{k:?} {a} vs {b}");
            }
        }
    }
}


#[cfg(test)]
mod v37_transform_acceptance_tests {
    #[test]
    fn det_band_relaxes_only_with_overwhelming_star_evidence() {
        let san = |det_min: f64, det_max: f64, dev: f64| Sanity {
            sim_dev_max: dev,
            sim_dev_rms: dev / 2.0,
            det_min,
            det_max,
            jac_dev_max: 0.1,
        };
        let asm = |n: i32, nn: f64, f2: f64| Assessment {
            n_eval: n,
            oob_frac: 0.1,
            nn_median: nn,
            frac_le2: f2,
            frac_le3: f2,
        };
        // 常规带内: 无条件通过
        assert!(sanity_ok_given_matches(&san(0.9, 1.1, 50.0), &asm(0, 99.0, 0.0)));
        // 行列式 1.251 略超常规上限 + 星表强匹配 -> 放行 (主机 95 帧合成序列第 94 帧的实测值)
        assert!(sanity_ok_given_matches(&san(0.818, 1.251, 160.0), &asm(795, 0.3, 0.95)));
        // 同样的行列式, 匹配证据弱 -> 仍拒
        assert!(!sanity_ok_given_matches(&san(0.818, 1.251, 160.0), &asm(795, 0.3, 0.55)));
        assert!(!sanity_ok_given_matches(&san(0.818, 1.251, 160.0), &asm(200, 0.3, 0.95)));
        assert!(!sanity_ok_given_matches(&san(0.818, 1.251, 160.0), &asm(795, 1.6, 0.95)));
        // 即使匹配很强, 行列式离谱或与相似变换偏离超过灾难上限 -> 拒
        assert!(!sanity_ok_given_matches(&san(0.3, 1.1, 50.0), &asm(795, 0.3, 0.95)));
        assert!(!sanity_ok_given_matches(&san(0.9, 2.5, 50.0), &asm(795, 0.3, 0.95)));
        assert!(!sanity_ok_given_matches(&san(0.818, 1.251, 300.0), &asm(795, 0.3, 0.95)));
    }

    use super::*;

    fn good_transform() -> Transform {
        let mut t = Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        t.pair_count = 50; t.median_residual = 0.2;
        t.val_n = 100; t.val_median = 0.5; t.val_frac2 = 0.9;
        t
    }

    #[test]
    fn acceptance_rejects_nan_fit_residual() {
        let mut t = good_transform(); t.median_residual = f64::NAN;
        assert!(!accept_transform(&t, 50, 50));
    }

    #[test]
    fn acceptance_rejects_non_finite_validation_metrics() {
        let mut t = good_transform(); t.val_median = f64::NAN;
        assert!(!accept_transform(&t, 50, 50));
        let mut t = good_transform(); t.val_frac2 = f64::INFINITY;
        assert!(!accept_transform(&t, 50, 50));
    }

    #[test]
    fn acceptance_keeps_finite_valid_transform() {
        let t = good_transform();
        assert!(accept_transform(&t, 50, 50));
    }
}

#[cfg(test)]
mod lens_tests {
    use super::*;

    #[test]
    fn lens_model_recovers_distorted_rotation() {
        let (w, h) = (3072, 4096);
        let (cx, cy, r) = (1536.0, 2048.0, 2560.0);
        let k = [-0.05, 0.055, -0.017];
        let (ki, _) = inverse_radial(&k).unwrap();
        let (c, s) = (0.05f64.cos(), 0.05f64.sin());
        let truth = LensWarp { cx, cy, r, k, h: [c, -s, 0.04, s, c, 0.07, 0.03, -0.02], ki };
        let mut seed = 1u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let star = |x: f64, y: f64| Star { x: x as f32, y: y as f32, value: 1.0, peak: 1.0, area: 4 };
        let mut a = Vec::new();
        let mut b = Vec::new();
        for _ in 0..900 {
            let (x, y) = (rnd() * w as f64, rnd() * h as f64);
            let (qx, qy) = truth.map(x, y);
            if qx > 0.0 && qy > 0.0 && qx < w as f64 && qy < h as f64 {
                a.push(star(x, y));
                b.push(star(qx, qy));
            }
        }
        // 起点: 二阶多项式 (引擎现有模型: 中心准、边角差)
        let centre = correspond_mutual(&a, &b, &PtMap::Trans(Box::new({
            let mut t = Transform::from_affine([[0.0; 3]; 2]);
            t.lens = Some(truth);
            t
        })), 1.0);
        let q = robust_fit_quadratic(&centre, w, h).unwrap();
        let fit = fit_lens(&a, &b, &poly_map(&q.coef_x, &q.coef_y, q.ncx, q.ncy, q.ns), w, h).expect("应拟合成功");
        for &(x, y) in &[(60.0, 60.0), (3000.0, 80.0), (70.0, 4000.0), (2990.0, 3990.0), (1536.0, 2048.0)] {
            let (p, q) = (fit.map(x, y), truth.map(x, y));
            let e = (p.0 - q.0).hypot(p.1 - q.1);
            assert!(e < 0.3, "({x},{y}) 误差 {e}px");
        }
    }
}

#[cfg(test)]
mod translation_seed_tests {
    use super::*;

    fn star(x: f64, y: f64, peak: f32) -> Star {
        Star { x: x as f32, y: y as f32, value: peak, peak, area: 4 }
    }

    #[test]
    fn translation_seed_recovers_small_shift_with_few_stars() {
        // 28 颗星纯平移 (5,-3) + 抖动 + 目标帧多出异星:
        // 星数 <40 时径向种子早退, 平移种子应找回并过验收门。
        let mut seed = 7u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut a = Vec::new();
        let mut b = Vec::new();
        for i in 0..28 {
            let (x, y) = (60.0 + rnd() * 1480.0, 60.0 + rnd() * 940.0);
            a.push(star(x, y, 200.0 - i as f32));
            b.push(star(x + 5.0 + (rnd() - 0.5) * 0.6, y - 3.0 + (rnd() - 0.5) * 0.6, 190.0 - i as f32));
        }
        for _ in 0..6 {
            b.push(star(60.0 + rnd() * 1480.0, 60.0 + rnd() * 940.0, 50.0));
        }
        let tf = translation_seed(&a, &b, 1600, 1067, false).expect("平移种子应成功");
        assert!(accept_transform(&tf, a.len(), b.len()), "pair={} resid={:.2}", tf.pair_count, tf.median_residual);
        let (qx, qy) = tf.map(800.0, 500.0);
        assert!((qx - 805.0).abs() < 1.5 && (qy - 497.0).abs() < 1.5, "map=({qx:.1},{qy:.1})");
    }

    #[test]
    fn translation_seed_rejects_unrelated_fields() {
        let mut seed = 99u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let a: Vec<Star> = (0..28).map(|i| star(60.0 + rnd() * 1480.0, 60.0 + rnd() * 940.0, 200.0 - i as f32)).collect();
        let b: Vec<Star> = (0..28).map(|i| star(60.0 + rnd() * 1480.0, 60.0 + rnd() * 940.0, 200.0 - i as f32)).collect();
        if let Some(tf) = translation_seed(&a, &b, 1600, 1067, false) {
            assert!(!accept_transform(&tf, a.len(), b.len()), "异场景不得过验收门");
        }
    }
}
