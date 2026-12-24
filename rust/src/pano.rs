//! 全景拼接: 多张成片按星点匹配相机转动, 球面投影后融合。
//!
//! 模型: 同一相机、同一焦距, 图与图之间只有转动 (三脚架上转向)。焦距由星点
//! 匹配自动估计。对齐依据是星星, 地景部分因两张之间星空移动可能错位。

use crate::detector::{detect, DEFAULT_THRESHOLD_COEFF};

const MATCH_PAIR_STARS: usize = 28;
const MATCH_OTHER_STARS: usize = 70;
const KEEP_STARS: usize = 400;
/// 偶然对上的星通常只有个位数; 真重叠远多于此。
const MIN_INLIERS: usize = 15;
const FINE_TOL_PX: f64 = 4.0;

type V3 = [f64; 3];
type M3 = [[f64; 3]; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let n = dot(a, a).sqrt();
    if n < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [a[0] / n, a[1] / n, a[2] / n]
    }
}
fn mv(m: &M3, v: V3) -> V3 {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}
fn tr(m: &M3) -> M3 {
    [[m[0][0], m[1][0], m[2][0]], [m[0][1], m[1][1], m[2][1]], [m[0][2], m[1][2], m[2][2]]]
}
fn mm(a: &M3, b: &M3) -> M3 {
    let bt = tr(b);
    [
        [dot(a[0], bt[0]), dot(a[0], bt[1]), dot(a[0], bt[2])],
        [dot(a[1], bt[0]), dot(a[1], bt[1]), dot(a[1], bt[2])],
        [dot(a[2], bt[0]), dot(a[2], bt[1]), dot(a[2], bt[2])],
    ]
}
const IDENT: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// 旋转向量 → 旋转矩阵。
fn rodrigues(r: V3) -> M3 {
    let th = dot(r, r).sqrt();
    if th < 1e-12 {
        return IDENT;
    }
    let k = [r[0] / th, r[1] / th, r[2] / th];
    let (s, c) = th.sin_cos();
    let t = 1.0 - c;
    [
        [c + k[0] * k[0] * t, k[0] * k[1] * t - k[2] * s, k[0] * k[2] * t + k[1] * s],
        [k[1] * k[0] * t + k[2] * s, c + k[1] * k[1] * t, k[1] * k[2] * t - k[0] * s],
        [k[2] * k[0] * t - k[1] * s, k[2] * k[1] * t + k[0] * s, c + k[2] * k[2] * t],
    ]
}

/// 一张输入图。`px` 为 packed ARGB。
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<i32>,
}

struct Feat {
    w: f64,
    h: f64,
    /// 星点 (相对图像中心的像素坐标), 按亮度降序。
    stars: Vec<[f64; 2]>,
}

fn ray(p: [f64; 2], f: f64) -> V3 {
    norm([p[0], p[1], f])
}

fn project(v: V3, f: f64) -> Option<[f64; 2]> {
    if v[2] <= 0.05 {
        return None;
    }
    Some([f * v[0] / v[2], f * v[1] / v[2]])
}

fn features(img: &Image) -> Feat {
    let gray: Vec<f32> = img
        .px
        .iter()
        .map(|&p| {
            0.299 * ((p >> 16) & 0xff) as f32 + 0.587 * ((p >> 8) & 0xff) as f32 + 0.114 * (p & 0xff) as f32
        })
        .collect();
    let mut det = detect(&gray, img.w, img.h, DEFAULT_THRESHOLD_COEFF);
    det.stars.sort_by(|a, b| b.value.total_cmp(&a.value));
    det.stars.truncate(KEEP_STARS);
    Feat {
        w: img.w as f64,
        h: img.h as f64,
        stars: det
            .stars
            .iter()
            .map(|s| [s.x as f64 + 0.5 - img.w as f64 / 2.0, s.y as f64 + 0.5 - img.h as f64 / 2.0])
            .collect(),
    }
}

/// 两对方向确定一个转动: 使 R·b0≈a0, R·b1≈a1。
fn triad(a0: V3, a1: V3, b0: V3, b1: V3) -> M3 {
    let frame = |u: V3, v: V3| -> M3 {
        let z = norm(cross(u, v));
        let y = cross(z, u);
        tr(&[u, y, z])
    };
    mm(&frame(a0, a1), &tr(&frame(b0, b1)))
}

/// B 星经 R 投到 A 图, 找 tol 内最近的 A 星。返回 (a 序号, b 序号)。
fn correspond(a: &Feat, b: &Feat, r: &M3, f: f64, tol: f64, limit: usize) -> Vec<(usize, usize)> {
    let mut used = vec![false; a.stars.len()];
    let mut out = Vec::new();
    for (bi, &s) in b.stars.iter().take(limit).enumerate() {
        let Some(p) = project(mv(r, ray(s, f)), f) else { continue };
        if p[0].abs() > a.w / 2.0 || p[1].abs() > a.h / 2.0 {
            continue;
        }
        let mut best = None;
        let mut bd = tol * tol;
        for (ai, q) in a.stars.iter().enumerate() {
            let d = (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2);
            if d < bd && !used[ai] {
                bd = d;
                best = Some(ai);
            }
        }
        if let Some(ai) = best {
            used[ai] = true;
            out.push((ai, bi));
        }
    }
    out
}

fn solve<const N: usize>(mut m: [[f64; N]; N], mut v: [f64; N]) -> Option<[f64; N]> {
    for i in 0..N {
        let piv = (i..N).max_by(|&x, &y| m[x][i].abs().total_cmp(&m[y][i].abs()))?;
        if m[piv][i].abs() < 1e-12 {
            return None;
        }
        m.swap(i, piv);
        v.swap(i, piv);
        for k in i + 1..N {
            let g = m[k][i] / m[i][i];
            for j in i..N {
                m[k][j] -= g * m[i][j];
            }
            v[k] -= g * v[i];
        }
    }
    let mut x = [0.0; N];
    for i in (0..N).rev() {
        let s: f64 = (i + 1..N).map(|j| m[i][j] * x[j]).sum();
        x[i] = (v[i] - s) / m[i][i];
    }
    Some(x)
}

/// 对匹配点做高斯-牛顿, 同时修正转动与焦距。
fn refine_pair(a: &Feat, b: &Feat, r: &mut M3, f: &mut f64, m: &[(usize, usize)]) {
    for _ in 0..4 {
        let mut jtj = [[0.0f64; 4]; 4];
        let mut jte = [0.0f64; 4];
        for &(ai, bi) in m {
            let eval = |d: [f64; 4]| -> Option<[f64; 2]> {
                let rr = mm(&rodrigues([d[0], d[1], d[2]]), r);
                let ff = *f * (1.0 + d[3]);
                let p = project(mv(&rr, ray(b.stars[bi], ff)), ff)?;
                Some([p[0] - a.stars[ai][0], p[1] - a.stars[ai][1]])
            };
            let Some(e) = eval([0.0; 4]) else { continue };
            let mut j = [[0.0f64; 4]; 2];
            for k in 0..4 {
                let mut d = [0.0; 4];
                d[k] = 1e-6;
                let Some(e2) = eval(d) else { continue };
                j[0][k] = (e2[0] - e[0]) / 1e-6;
                j[1][k] = (e2[1] - e[1]) / 1e-6;
            }
            let w = 1.0 / (1.0 + (e[0] * e[0] + e[1] * e[1]) / 9.0);
            for row in 0..2 {
                for p in 0..4 {
                    for q in 0..4 {
                        jtj[p][q] += w * j[row][p] * j[row][q];
                    }
                    jte[p] -= w * j[row][p] * e[row];
                }
            }
        }
        for p in 0..4 {
            jtj[p][p] *= 1.0 + 1e-6;
        }
        let Some(x) = solve(jtj, jte) else { return };
        *r = mm(&rodrigues([x[0], x[1], x[2]]), r);
        *f *= (1.0 + x[3]).clamp(0.9, 1.1);
    }
}

#[derive(Clone)]
struct PairFit {
    i: usize,
    j: usize,
    /// j 相机坐标 → i 相机坐标。
    r: M3,
    f: f64,
    matches: Vec<(usize, usize)>,
}

fn match_pair(a: &Feat, b: &Feat, i: usize, j: usize, f_list: &[f64]) -> Option<PairFit> {
    let na = a.stars.len().min(MATCH_PAIR_STARS);
    let nb = b.stars.len().min(MATCH_OTHER_STARS);
    let na_all = a.stars.len().min(MATCH_OTHER_STARS);
    if na < 4 || nb < 4 {
        return None;
    }
    let mut best: Option<PairFit> = None;
    for &f0 in f_list {
        crate::progress::check();
        let ra: Vec<V3> = a.stars.iter().take(na_all).map(|&s| ray(s, f0)).collect();
        let rb: Vec<V3> = b.stars.iter().take(nb).map(|&s| ray(s, f0)).collect();
        let mut bp: Vec<(f64, usize, usize)> = Vec::new();
        for x in 0..nb {
            for y in x + 1..nb {
                bp.push((dot(rb[x], rb[y]).clamp(-1.0, 1.0).acos(), x, y));
            }
        }
        bp.sort_by(|p, q| p.0.total_cmp(&q.0));
        let coarse = 0.012 * f0;
        // (内点数, 转动)
        let mut top: Vec<(usize, M3)> = Vec::new();
        // A 侧两颗星可以是任意亮星: 重叠区可能只在画面一侧
        for u in 0..na_all {
            // 配对内层是全景最长的一段无检查循环 (无关图拒绝要跑满
            // 全部焦距档), 按 u 行粒度检查取消。
            crate::progress::check();
            for v in u + 1..na_all {
                if u >= na && v >= na {
                    continue;
                }
                let th = dot(ra[u], ra[v]).clamp(-1.0, 1.0).acos();
                if th < 0.08 {
                    continue;
                }
                let lo = bp.partition_point(|p| p.0 < th * 0.96);
                for &(tb, x, y) in &bp[lo..] {
                    if tb > th * 1.04 {
                        break;
                    }
                    for (p, q) in [(x, y), (y, x)] {
                        let r = triad(ra[u], ra[v], rb[p], rb[q]);
                        // 快速否决: 明显不合理的转动 (相机在画面内翻转超过 60°)
                        if r[2][2] < 0.3 || r[0][0] < 0.3 {
                            continue;
                        }
                        let n = correspond(a, b, &r, f0, coarse, 24).len();
                        if n >= 5 && (top.len() < 12 || n > top[top.len() - 1].0) {
                            let n2 = correspond(a, b, &r, f0, coarse, nb).len();
                            let pos = top.partition_point(|t| t.0 >= n2);
                            top.insert(pos, (n2, r));
                            top.truncate(12);
                        }
                    }
                }
            }
        }
        for (_, r0) in top {
            let (mut r, mut f) = (r0, f0);
            for tol in [coarse, coarse * 0.6, 14.0, 7.0, FINE_TOL_PX] {
                let m = correspond(a, b, &r, f, tol.max(FINE_TOL_PX), KEEP_STARS);
                if m.len() < 4 {
                    break;
                }
                refine_pair(a, b, &mut r, &mut f, &m);
            }
            let m = correspond(a, b, &r, f, FINE_TOL_PX, KEEP_STARS);
            // 重叠区里 B 的星应有相当比例在 A 中找到对应, 否则是凑巧
            let overlap = b
                .stars
                .iter()
                .filter(|&&s| {
                    project(mv(&r, ray(s, f)), f)
                        .map_or(false, |q| q[0].abs() <= a.w / 2.0 && q[1].abs() <= a.h / 2.0)
                })
                .count();
            if m.len() >= MIN_INLIERS && m.len() * 4 >= overlap.min(a.stars.len()) && best.as_ref().map_or(true, |p| m.len() > p.matches.len()) {
                best = Some(PairFit { i, j, r, f, matches: m });
            }
        }
    }
    best
}

/// 拼接结果。
pub struct Pano {
    pub w: i32,
    pub h: i32,
    pub px: Vec<i32>,
    pub focal_px: f64,
    /// (i, j, 匹配星数, 重投影中位误差 px)
    pub links: Vec<(usize, usize, usize, f64)>,
    pub cropped: bool,
}

struct Solved {
    rot: Vec<M3>,
    f: f64,
    links: Vec<(usize, usize, usize, f64)>,
    pairs: Vec<PairFit>,
}

fn align(feats: &[Feat]) -> Result<Solved, String> {
    let n = feats.len();
    let base = feats[0].w.max(feats[0].h);
    // 焦距/长边: 手机超广角 13mm 等效约 0.375, 主摄 24mm 约 0.69,
    // 20mm 全画幅约 0.555; 下限取 0.30 覆盖超广角, 上限放宽到长焦
    let mut f_list = Vec::new();
    let mut f = 0.30 * base;
    while f < 3.6 * base {
        f_list.push(f);
        f *= 1.075;
    }
    let mut pairs: Vec<PairFit> = Vec::new();
    let mut found_f: Option<f64> = None;
    let total = n * (n - 1) / 2;
    crate::progress::begin(total);
    for i in 0..n {
        for j in i + 1..n {
            // 第一对匹配成功后, 同一相机的焦距只在其附近搜索
            let near;
            let list: &[f64] = match found_f {
                Some(v) => {
                    near = [v * 0.97, v, v * 1.03];
                    &near
                }
                None => &f_list,
            };
            if let Some(p) = match_pair(&feats[i], &feats[j], i, j, list) {
                if p.matches.len() >= 2 * MIN_INLIERS && found_f.is_none() {
                    found_f = Some(p.f);
                }
                pairs.push(p);
            }
            crate::progress::tick();
        }
    }
    if pairs.is_empty() {
        return Err("没有找到可拼接的重叠: 相邻两张需要有约三成以上重叠, 并且能看到星星。".into());
    }
    let mut fs: Vec<(f64, usize)> = pairs.iter().map(|p| (p.f, p.matches.len())).collect();
    fs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = fs.iter().map(|x| x.1).sum::<usize>() / 2;
    let mut acc = 0;
    let mut f = fs[0].0;
    for &(v, c) in &fs {
        acc += c;
        f = v;
        if acc >= half {
            break;
        }
    }
    // 生成树: 从匹配最多的图出发, 每次接上匹配最多的一条边
    let degree = |k: usize| pairs.iter().filter(|p| p.i == k || p.j == k).map(|p| p.matches.len()).sum::<usize>();
    let root = (0..n).max_by_key(|&k| degree(k)).unwrap_or(0);
    let mut rot = vec![IDENT; n];
    let mut placed = vec![false; n];
    placed[root] = true;
    loop {
        let next = pairs
            .iter()
            .filter(|p| placed[p.i] != placed[p.j])
            .max_by_key(|p| p.matches.len());
        let Some(p) = next else { break };
        if placed[p.i] {
            rot[p.j] = mm(&rot[p.i], &p.r);
            placed[p.j] = true;
        } else {
            rot[p.i] = mm(&rot[p.j], &tr(&p.r));
            placed[p.i] = true;
        }
    }
    let missing: Vec<String> = (0..n).filter(|&k| !placed[k]).map(|k| (k + 1).to_string()).collect();
    if !missing.is_empty() {
        return Err(format!("第 {} 张和其它照片找不到重叠, 请去掉或补拍过渡照片。", missing.join("、")));
    }
    // 和生成树解明显矛盾的边是误匹配, 不参与细调
    pairs.retain(|p| {
        let expect = mm(&tr(&rot[p.i]), &rot[p.j]);
        let bad = p
            .matches
            .iter()
            .filter(|&&(a, b)| {
                let q = project(mv(&expect, ray(feats[p.j].stars[b], f)), f);
                q.map_or(true, |q| {
                    let s = feats[p.i].stars[a];
                    (q[0] - s[0]).powi(2) + (q[1] - s[1]).powi(2) > (0.02 * f).powi(2)
                })
            })
            .count();
        bad * 2 < p.matches.len()
    });
    // 全局细调: 逐张转动对所有邻居取最小二乘, 再整体调焦距
    for _sweep in 0..25 {
        crate::progress::check();
        for k in (0..n).filter(|&k| k != root) {
            let mut jtj = [[0.0f64; 3]; 3];
            let mut jte = [0.0f64; 3];
            for p in pairs.iter().filter(|p| p.i == k || p.j == k) {
                for &(a, b) in &p.matches {
                    let (mine, other, o) = if p.i == k { (a, b, p.j) } else { (b, a, p.i) };
                    let target = mv(&rot[o], ray(feats[o].stars[other], f));
                    let cur = mv(&rot[k], ray(feats[k].stars[mine], f));
                    // 小转动 d: cur + d×cur ≈ target
                    let e = [target[0] - cur[0], target[1] - cur[1], target[2] - cur[2]];
                    let w = 1.0 / (1.0 + dot(e, e) * f * f / 9.0);
                    let j = [[0.0, cur[2], -cur[1]], [-cur[2], 0.0, cur[0]], [cur[1], -cur[0], 0.0]];
                    for row in 0..3 {
                        for x in 0..3 {
                            for y in 0..3 {
                                jtj[x][y] += w * j[row][x] * j[row][y];
                            }
                            jte[x] += w * j[row][x] * e[row];
                        }
                    }
                }
            }
            if let Some(d) = solve(jtj, jte) {
                rot[k] = mm(&rodrigues(d), &rot[k]);
            }
        }
        let cost = |ff: f64| -> f64 {
            pairs
                .iter()
                .flat_map(|p| p.matches.iter().map(move |&(a, b)| (p, a, b)))
                .map(|(p, a, b)| {
                    let x = mv(&rot[p.i], ray(feats[p.i].stars[a], ff));
                    let y = mv(&rot[p.j], ray(feats[p.j].stars[b], ff));
                    let e = [x[0] - y[0], x[1] - y[1], x[2] - y[2]];
                    (dot(e, e) * ff * ff).min(25.0)
                })
                .sum()
        };
        let (c0, cm, cp) = (cost(f), cost(f * 0.998), cost(f * 1.002));
        let curv = cm + cp - 2.0 * c0;
        if curv > 1e-9 {
            f *= 1.0 + (0.5 * (cm - cp) / curv).clamp(-3.0, 3.0) * 0.002;
        }
    }
    let links = pairs
        .iter()
        .map(|p| {
            let mut e: Vec<f64> = p
                .matches
                .iter()
                .map(|&(a, b)| {
                    let x = mv(&rot[p.i], ray(feats[p.i].stars[a], f));
                    let y = mv(&rot[p.j], ray(feats[p.j].stars[b], f));
                    dot([x[0] - y[0], x[1] - y[1], x[2] - y[2]], [x[0] - y[0], x[1] - y[1], x[2] - y[2]]).sqrt() * f
                })
                .collect();
            e.sort_by(|a, b| a.total_cmp(b));
            (p.i, p.j, p.matches.len(), e[e.len() / 2])
        })
        .collect();
    Ok(Solved { rot, f, links, pairs })
}

#[inline]
fn channels(p: i32) -> [f32; 3] {
    [((p >> 16) & 0xff) as f32, ((p >> 8) & 0xff) as f32, (p & 0xff) as f32]
}

/// Catmull-Rom 取样; (x, y) 为以像素中心为整数的坐标。
fn sample(img: &Image, x: f64, y: f64) -> [f32; 3] {
    let (xi, yi) = (x.floor(), y.floor());
    let weights = |t: f32| {
        let t2 = t * t;
        let t3 = t2 * t;
        [
            -0.5 * t3 + t2 - 0.5 * t,
            1.5 * t3 - 2.5 * t2 + 1.0,
            -1.5 * t3 + 2.0 * t2 + 0.5 * t,
            0.5 * t3 - 0.5 * t2,
        ]
    };
    let wx = weights((x - xi) as f32);
    let wy = weights((y - yi) as f32);
    let mut out = [0f32; 3];
    for (j, wj) in wy.iter().enumerate() {
        let py = (yi as i32 - 1 + j as i32).clamp(0, img.h - 1);
        for (i, wi) in wx.iter().enumerate() {
            let px = (xi as i32 - 1 + i as i32).clamp(0, img.w - 1);
            let c = channels(img.px[(py * img.w + px) as usize]);
            for k in 0..3 {
                out[k] += c[k] * wi * wj;
            }
        }
    }
    out
}

/// 各图的加性色彩偏移, 让重叠区背景一致 (第 0 张不动)。
fn color_offsets(images: &[Image], s: &Solved) -> Vec<[f32; 3]> {
    let n = images.len();
    // (i, j, median(I_j - I_i))
    let mut edges = Vec::new();
    for p in &s.pairs {
        crate::progress::check();
        let (a, b) = (&images[p.i], &images[p.j]);
        let r = mm(&tr(&s.rot[p.i]), &s.rot[p.j]);
        let mut d: [Vec<f32>; 3] = Default::default();
        for gy in 0..60 {
            for gx in 0..60 {
                let bx = (gx as f64 + 0.5) / 60.0 * b.w as f64;
                let by = (gy as f64 + 0.5) / 60.0 * b.h as f64;
                let q = mv(&r, ray([bx - b.w as f64 / 2.0, by - b.h as f64 / 2.0], s.f));
                let Some(pa) = project(q, s.f) else { continue };
                let (ax, ay) = (pa[0] + a.w as f64 / 2.0, pa[1] + a.h as f64 / 2.0);
                if ax < 0.0 || ay < 0.0 || ax >= a.w as f64 || ay >= a.h as f64 {
                    continue;
                }
                let ca = channels(a.px[(ay as i32 * a.w + ax as i32) as usize]);
                let cb = channels(b.px[(by as i32 * b.w + bx as i32) as usize]);
                for k in 0..3 {
                    d[k].push(cb[k] - ca[k]);
                }
            }
        }
        if d[0].len() < 30 {
            continue;
        }
        let med = |v: &mut Vec<f32>| {
            v.sort_by(|x, y| x.total_cmp(y));
            v[v.len() / 2]
        };
        edges.push((p.i, p.j, [med(&mut d[0]), med(&mut d[1]), med(&mut d[2])]));
    }
    let mut off = vec![[0f32; 3]; n];
    for _ in 0..50 {
        for k in 0..n {
            let mut sum = [0f32; 3];
            let mut cnt = 0;
            for &(i, j, d) in &edges {
                // 要求 I_i + off_i == I_j + off_j
                if i == k {
                    for c in 0..3 {
                        sum[c] += off[j][c] + d[c];
                    }
                    cnt += 1;
                } else if j == k {
                    for c in 0..3 {
                        sum[c] += off[i][c] - d[c];
                    }
                    cnt += 1;
                }
            }
            if cnt > 0 {
                off[k] = [sum[0] / cnt as f32, sum[1] / cnt as f32, sum[2] / cnt as f32];
            }
        }
    }
    // 整体归到平均为零, 不改变总体亮度
    let mut mean = [0f32; 3];
    for o in &off {
        for c in 0..3 {
            mean[c] += o[c] / n as f32;
        }
    }
    for o in off.iter_mut() {
        for c in 0..3 {
            o[c] -= mean[c];
        }
    }
    off
}

/// 覆盖区内面积最大的轴对齐矩形 (x, y, w, h)。
fn largest_rect(covered: &[bool], w: usize, h: usize) -> (usize, usize, usize, usize) {
    let mut height = vec![0usize; w + 1];
    let mut best = (0, 0, 0, 0);
    let mut area = 0;
    for y in 0..h {
        for x in 0..w {
            height[x] = if covered[y * w + x] { height[x] + 1 } else { 0 };
        }
        let mut st: Vec<usize> = Vec::new();
        for x in 0..=w {
            while let Some(&t) = st.last() {
                if height[t] <= height[x] {
                    break;
                }
                st.pop();
                let left = st.last().map_or(0, |&l| l + 1);
                let a = height[t] * (x - left);
                if a > area {
                    area = a;
                    best = (left, y + 1 - height[t], x - left, height[t]);
                }
            }
            st.push(x);
        }
    }
    best
}

/// 拼接。`max_pixels` 限制输出大小, `crop` 裁掉黑边。
pub fn stitch(
    images: &[Image],
    max_pixels: usize,
    crop: bool,
    note: &mut dyn FnMut(&str),
) -> Result<Pano, String> {
    if images.len() < 2 {
        return Err("全景拼接至少需要 2 张照片".into());
    }
    if images.iter().any(|m| m.w < 64 || m.h < 64 || m.px.len() != m.w as usize * m.h as usize) {
        return Err("全景输入尺寸无效".into());
    }
    crate::progress::new_stage();
    note("正在检测星点…");
    // 星点检测逐张检查取消: 单张检测本身不可中断, 但 12 张上限下
    // 最多多等一张的检测时间。
    let feats: Vec<Feat> = images
        .iter()
        .map(|img| {
            crate::progress::check();
            features(img)
        })
        .collect();
    if let Some(k) = feats.iter().position(|f| f.stars.len() < 12) {
        return Err(format!("第 {} 张检测到的星点太少, 无法拼接。", k + 1));
    }
    note("正在匹配重叠区域…");
    let s = align(&feats)?;

    // 投影中心: 各图朝向与“下方向”的平均
    let mut fw = [0.0; 3];
    let mut down = [0.0; 3];
    for r in &s.rot {
        let a = mv(r, [0.0, 0.0, 1.0]);
        let b = mv(r, [0.0, 1.0, 0.0]);
        for k in 0..3 {
            fw[k] += a[k];
            down[k] += b[k];
        }
    }
    let fw = norm(fw);
    let p = dot(down, fw);
    let down = norm([down[0] - p * fw[0], down[1] - p * fw[1], down[2] - p * fw[2]]);
    let right = cross(down, fw);

    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for (img, r) in images.iter().zip(&s.rot) {
        let (w, h) = (img.w as f64, img.h as f64);
        for k in 0..=64 {
            let t = k as f64 / 64.0;
            for e in [[t * w, 0.0], [t * w, h], [0.0, t * h], [w, t * h]] {
                let d = mv(r, ray([e[0] - w / 2.0, e[1] - h / 2.0], s.f));
                let lon = dot(d, right).atan2(dot(d, fw));
                let lat = dot(d, down).clamp(-1.0, 1.0).asin();
                lo = [lo[0].min(lon), lo[1].min(lat)];
                hi = [hi[0].max(lon), hi[1].max(lat)];
            }
        }
    }
    if hi[0] - lo[0] > 5.5 {
        return Err("拼接范围超过一圈, 请分段拼接。".into());
    }
    let mut scale = s.f;
    let size = |sc: f64| (((hi[0] - lo[0]) * sc).ceil(), ((hi[1] - lo[1]) * sc).ceil());
    let (ow, oh) = size(scale);
    if ow * oh > max_pixels as f64 {
        scale *= (max_pixels as f64 / (ow * oh)).sqrt();
    }
    let (ow, oh) = size(scale);
    let (ow, oh) = (ow as usize, oh as usize);
    if ow < 64 || oh < 64 {
        return Err("拼接结果尺寸异常".into());
    }

    crate::progress::new_stage();
    note("正在拼接融合…");
    let offs = color_offsets(images, &s);
    let inv: Vec<M3> = s.rot.iter().map(tr).collect();
    let mut px = vec![0xff00_0000u32 as i32; ow * oh];
    let mut covered = vec![false; ow * oh];
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    const ROWS: usize = 64;
    crate::progress::begin(oh.div_ceil(ROWS));
    for (block, (pb, cb)) in px.chunks_mut(ow * ROWS).zip(covered.chunks_mut(ow * ROWS)).enumerate() {
        crate::progress::tick();
        let y0 = block * ROWS;
        let rows_per = (pb.len() / ow).div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            for (t, (pt, ct)) in pb.chunks_mut(ow * rows_per).zip(cb.chunks_mut(ow * rows_per)).enumerate() {
                let (s, inv, offs) = (&s, &inv, &offs);
                scope.spawn(move || {
                    for (ly, (pr, cr)) in pt.chunks_mut(ow).zip(ct.chunks_mut(ow)).enumerate() {
                        let y = y0 + t * rows_per + ly;
                        let lat = lo[1] + (y as f64 + 0.5) / scale;
                        let (slat, clat) = lat.sin_cos();
                        for x in 0..ow {
                            let lon = lo[0] + (x as f64 + 0.5) / scale;
                            let (slon, clon) = lon.sin_cos();
                            let mut d = [0.0; 3];
                            for k in 0..3 {
                                d[k] = clat * (clon * fw[k] + slon * right[k]) + slat * down[k];
                            }
                            let mut acc = [0f32; 3];
                            let mut sw = 0f32;
                            for (i, img) in images.iter().enumerate() {
                                let Some(q) = project(mv(&inv[i], d), s.f) else { continue };
                                let ix = q[0] + img.w as f64 / 2.0;
                                let iy = q[1] + img.h as f64 / 2.0;
                                if ix < 0.0 || iy < 0.0 || ix > img.w as f64 || iy > img.h as f64 {
                                    continue;
                                }
                                // 离本图边缘越远权重越大; 高次幂让过渡带窄、重影少
                                let e = (ix.min(img.w as f64 - ix) / (img.w as f64 / 2.0))
                                    .min(iy.min(img.h as f64 - iy) / (img.h as f64 / 2.0))
                                    as f32;
                                let w = e.max(0.0).powi(6) + 1e-9;
                                let c = sample(img, ix - 0.5, iy - 0.5);
                                for k in 0..3 {
                                    acc[k] += w * (c[k] + offs[i][k]);
                                }
                                sw += w;
                            }
                            if sw > 0.0 {
                                let v = |k: usize| (acc[k] / sw).round().clamp(0.0, 255.0) as u32;
                                pr[x] = (0xff00_0000u32 | (v(0) << 16) | (v(1) << 8) | v(2)) as i32;
                                cr[x] = true;
                            }
                        }
                    }
                });
            }
        });
    }

    let (mut w, mut h, mut cropped) = (ow, oh, false);
    if crop {
        let (rx, ry, rw, rh) = largest_rect(&covered, ow, oh);
        let used = covered.iter().filter(|&&c| c).count();
        // 裁掉后仍保留大部分画面才裁, 否则保留黑边
        if rw >= 64 && rh >= 64 && rw * rh * 10 >= used * 6 {
            let mut out = Vec::with_capacity(rw * rh);
            for y in ry..ry + rh {
                out.extend_from_slice(&px[y * ow + rx..y * ow + rx + rw]);
            }
            px = out;
            w = rw;
            h = rh;
            cropped = true;
        }
    }
    Ok(Pano { w: w as i32, h: h as i32, px, focal_px: s.f, links: s.links, cropped })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 固定在天球上的合成星场, 渲染成相机朝向 `rot` 的一张照片。
    fn render(rot: &M3, f: f64, w: i32, h: i32) -> Image {
        let mut seed = 12345u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 1_000_000) as f64 / 1_000_000.0
        };
        let mut lum = vec![20f32; (w * h) as usize];
        let inv = tr(rot);
        for _ in 0..2500 {
            let d = norm([(rnd() - 0.5) * 2.4, (rnd() - 0.5) * 2.0, 1.0]);
            let peak = 40.0 + 200.0 * rnd().powi(4) as f32;
            let Some(p) = project(mv(&inv, d), f) else { continue };
            let (x, y) = (p[0] + w as f64 / 2.0 - 0.5, p[1] + h as f64 / 2.0 - 0.5);
            for py in (y as i32 - 4)..=(y as i32 + 4) {
                for px in (x as i32 - 4)..=(x as i32 + 4) {
                    if px < 0 || py < 0 || px >= w || py >= h {
                        continue;
                    }
                    let r2 = (px as f64 - x).powi(2) + (py as f64 - y).powi(2);
                    lum[(py * w + px) as usize] += peak * (-r2 / 3.0).exp() as f32;
                }
            }
        }
        let px = lum
            .iter()
            .map(|&v| {
                let c = v.min(255.0) as u32;
                (0xff00_0000u32 | (c << 16) | (c << 8) | c) as i32
            })
            .collect();
        Image { w, h, px }
    }

    #[test]
    fn three_views_stitch_with_recovered_focal_length() {
        let f = 900.0;
        let rots = [
            rodrigues([0.0, -0.33, 0.0]),
            rodrigues([0.02, 0.0, 0.04]),
            rodrigues([-0.03, 0.34, -0.03]),
        ];
        let images: Vec<Image> = rots.iter().map(|r| render(r, f, 600, 800)).collect();
        let pano = stitch(&images, 10_000_000, true, &mut |_| {}).expect("stitch");
        assert!((pano.focal_px - f).abs() / f < 0.01, "f={}", pano.focal_px);
        assert!(pano.links.iter().any(|l| l.2 >= 20));
        assert!(pano.links.iter().all(|l| l.3 < 1.0), "{:?}", pano.links);
        assert!(pano.w > 1000 && pano.h > 600, "{}x{}", pano.w, pano.h);
    }

    #[test]
    fn unrelated_views_are_rejected() {
        let a = render(&rodrigues([0.0, -0.9, 0.0]), 900.0, 400, 500);
        let b = render(&rodrigues([0.0, 0.9, 0.0]), 900.0, 400, 500);
        assert!(stitch(&[a, b], 10_000_000, true, &mut |_| {}).is_err());
    }
}
