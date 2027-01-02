//! 背景梯度提取 (spec bg_extract=1, 默认关): 8×6 格 20 百分位采样,
//! 二次多项式 + 3×2 高斯径向基稳健拟合 (正残差 IRLS 降权, 星云/星点
//! 格被当离群压低权重), 只扣除模型相对其中位数的梯度分量, 背景
//! 基座保留; 修正量钳制 ±18% 背景参考。地景模式按天空蒙版加权,
//! 地面不动。关时调用方整段跳过, 既有口径逐字节不变。

#[allow(unused_imports)]
use super::*;
#[allow(unused_imports)]
use crate::store::{BandStore, F32};

pub struct BgExtractDiag {
    pub effective: bool,
    pub cells_used: usize,
    pub cells_rejected: usize,
    /// 最大修正量 / 背景参考 (三通道最大)。
    pub max_corr_frac: f64,
    /// 格值亮度相对中位数的 RMS (拟合前/扣除后, 以背景参考为单位)。
    pub rms_before: f64,
    pub rms_after: f64,
    pub reason: String,
}

impl BgExtractDiag {
    pub fn to_diag_string(&self) -> String {
        format!(
            "cells_used={} cells_rejected={} max_corr_frac={:.4} rms_before={:.4} rms_after={:.4} reason={}",
            self.cells_used,
            self.cells_rejected,
            self.max_corr_frac,
            self.rms_before,
            self.rms_after,
            if self.reason.is_empty() { "ok" } else { &self.reason }
        )
    }
}

const GX: usize = 8;
const GY: usize = 6;
const NB: usize = 12; // 6 多项式 + 6 RBF
const RBF_CX: [f64; 3] = [-0.66, 0.0, 0.66];
const RBF_CY: [f64; 2] = [-0.5, 0.5];
const RBF_SIGMA: f64 = 0.55;
/// 修正强度: 残差梯度不全扣, 留余量防星云边缘被啃。
const STRENGTH: f64 = 0.85;
const CAP_FRAC: f64 = 0.18;

fn basis(u: f64, v: f64) -> [f64; NB] {
    let mut b = [0f64; NB];
    b[0] = 1.0;
    b[1] = u;
    b[2] = v;
    b[3] = u * u;
    b[4] = u * v;
    b[5] = v * v;
    let mut k = 6;
    for &cy in &RBF_CY {
        for &cx in &RBF_CX {
            let d2 = (u - cx) * (u - cx) + (v - cy) * (v - cy);
            b[k] = (-d2 / (2.0 * RBF_SIGMA * RBF_SIGMA)).exp();
            k += 1;
        }
    }
    b
}

/// 加权岭回归 (正规方程 + 部分主元高斯消元)。y 已按背景参考归一。
fn ridge_fit(pts: &[(f64, f64)], y: &[f64], wgt: &[f64]) -> Option<[f64; NB]> {
    let mut a = [[0f64; NB]; NB];
    let mut t = [0f64; NB];
    for (i, &(u, v)) in pts.iter().enumerate() {
        let b = basis(u, v);
        let w = wgt[i];
        if w <= 0.0 {
            continue;
        }
        for r in 0..NB {
            t[r] += w * b[r] * y[i];
            for c in 0..NB {
                a[r][c] += w * b[r] * b[c];
            }
        }
    }
    for r in 0..NB {
        // 多项式近无正则; RBF 强收缩, 只补多项式表达不了的穹顶/凹陷。
        a[r][r] += if r < 6 { 0.01 } else { 2.0 };
    }
    // 高斯消元
    let mut m = [[0f64; NB + 1]; NB];
    for r in 0..NB {
        m[r][..NB].copy_from_slice(&a[r]);
        m[r][NB] = t[r];
    }
    for col in 0..NB {
        let mut piv = col;
        for r in col + 1..NB {
            if m[r][col].abs() > m[piv][col].abs() {
                piv = r;
            }
        }
        if m[piv][col].abs() < 1e-12 {
            return None;
        }
        m.swap(col, piv);
        let d = m[col][col];
        for r in 0..NB {
            if r == col {
                continue;
            }
            let f = m[r][col] / d;
            if f == 0.0 {
                continue;
            }
            for c in col..=NB {
                m[r][c] -= f * m[col][c];
            }
        }
    }
    let mut coef = [0f64; NB];
    for r in 0..NB {
        coef[r] = m[r][NB] / m[r][r];
    }
    Some(coef)
}

fn model_at(coef: &[f64; NB], u: f64, v: f64) -> f64 {
    let b = basis(u, v);
    coef.iter().zip(b.iter()).map(|(c, x)| c * x).sum()
}

struct FitOut {
    coef: [[f64; NB]; 3],
    /// 每通道模型中位数 (归一单位), 扣除量 = model - median。
    median: [f64; 3],
    weights: Vec<f64>,
    rms_before: f64,
    rms_after: f64,
}

/// cells: (u, v, [r,g,b] 格值); refs: 每通道背景参考 (格值中位数)。
/// 返回 None = 格太少/参考无效/拟合奇异。
fn fit_background(cells: &[(f64, f64, [f64; 3])], refs: [f64; 3]) -> Option<FitOut> {
    if cells.len() < 18 || refs.iter().any(|r| !(*r > 1e-9)) {
        return None;
    }
    let pts: Vec<(f64, f64)> = cells.iter().map(|c| (c.0, c.1)).collect();
    let yn: Vec<[f64; 3]> = cells
        .iter()
        .map(|c| [c.2[0] / refs[0], c.2[1] / refs[1], c.2[2] / refs[2]])
        .collect();
    let lum: Vec<f64> = yn.iter().map(|y| (y[0] + y[1] + y[2]) / 3.0).collect();
    let mut wgt = vec![1f64; cells.len()];
    let mut coef = [[0f64; NB]; 3];
    for _iter in 0..4 {
        for ch in 0..3 {
            let y: Vec<f64> = yn.iter().map(|v| v[ch]).collect();
            coef[ch] = ridge_fit(&pts, &y, &wgt)?;
        }
        // 亮度正残差 (星云/星点格) IRLS 降权; 负残差 (暗角/梯度) 保留。
        let resid: Vec<f64> = pts
            .iter()
            .enumerate()
            .map(|(i, &(u, v))| {
                let m: f64 = (0..3).map(|ch| model_at(&coef[ch], u, v)).sum::<f64>() / 3.0;
                lum[i] - m
            })
            .collect();
        let mut absr: Vec<f64> = resid.iter().map(|r| r.abs()).collect();
        absr.sort_by(|a, b| a.total_cmp(b));
        let mad = absr[absr.len() / 2];
        let k = (2.0 * 1.4826 * mad).max(0.04);
        for i in 0..cells.len() {
            wgt[i] = if resid[i] <= k {
                1.0
            } else {
                (k / resid[i]).powi(2)
            };
        }
    }
    // 模型中位数 (33×25 网格)
    let mut median = [0f64; 3];
    for ch in 0..3 {
        let mut vals = Vec::with_capacity(33 * 25);
        for iy in 0..25 {
            let v = -1.0 + 2.0 * iy as f64 / 24.0;
            for ix in 0..33 {
                let u = -1.0 + 2.0 * ix as f64 / 32.0;
                vals.push(model_at(&coef[ch], u, v));
            }
        }
        vals.sort_by(|a, b| a.total_cmp(b));
        median[ch] = vals[vals.len() / 2];
    }
    let med_lum = {
        let mut l = lum.clone();
        l.sort_by(|a, b| a.total_cmp(b));
        l[l.len() / 2]
    };
    let (mut sb, mut sa, mut sw) = (0f64, 0f64, 0f64);
    for (i, &(u, v)) in pts.iter().enumerate() {
        let m: f64 = (0..3).map(|ch| model_at(&coef[ch], u, v)).sum::<f64>() / 3.0;
        let mm: f64 = median.iter().sum::<f64>() / 3.0;
        sb += wgt[i] * (lum[i] - med_lum).powi(2);
        sa += wgt[i] * (lum[i] - STRENGTH * (m - mm) - med_lum).powi(2);
        sw += wgt[i];
    }
    Some(FitOut {
        coef,
        median,
        weights: wgt,
        rms_before: (sb / sw.max(1e-9)).sqrt(),
        rms_after: (sa / sw.max(1e-9)).sqrt(),
    })
}

/// p_mask < 0 = 全图天空; 否则蒙版平面 (0..1), 采样与扣除均按蒙版加权。
pub fn bg_extract_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_mask: i32,
    w: i32,
    h: i32,
) -> PRes<BgExtractDiag> {
    let mut diag = BgExtractDiag {
        effective: false,
        cells_used: 0,
        cells_rejected: 0,
        max_corr_frac: 0.0,
        rms_before: 0.0,
        rms_after: 0.0,
        reason: String::new(),
    };
    if w < 256 || h < 256 {
        diag.reason = "image_too_small".to_string();
        return Ok(diag);
    }
    // ---- 格采样 (20 百分位) ----
    let stride = ((w.min(h) / 700).max(2)) as usize;
    let mut samples: Vec<[Vec<f32>; 3]> = (0..GX * GY).map(|_| [Vec::new(), Vec::new(), Vec::new()]).collect();
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let bands: [Vec<f32>; 3] = [
            band_f(st, p_img[0], w, y0, rows)?,
            band_f(st, p_img[1], w, y0, rows)?,
            band_f(st, p_img[2], w, y0, rows)?,
        ];
        let mb = if p_mask >= 0 {
            band_f(st, p_mask, w, y0, rows)?
        } else {
            Vec::new()
        };
        for ly in (0..rows as usize).step_by(stride) {
            let y = y0 as usize + ly;
            let gy = (y * GY / h as usize).min(GY - 1);
            let base = ly * w as usize;
            for x in (0..w as usize).step_by(stride) {
                if p_mask >= 0 && mb[base + x] < 0.5 {
                    continue;
                }
                let gx = (x * GX / w as usize).min(GX - 1);
                let cell = &mut samples[gy * GX + gx];
                for ch in 0..3 {
                    cell[ch].push(bands[ch][base + x]);
                }
            }
        }
    }
    let mut cells: Vec<(f64, f64, [f64; 3])> = Vec::new();
    for gy in 0..GY {
        for gx in 0..GX {
            let cell = &mut samples[gy * GX + gx];
            if cell[0].len() < 200 {
                continue;
            }
            let mut vals = [0f64; 3];
            for ch in 0..3 {
                cell[ch].sort_by(|a, b| a.total_cmp(b));
                vals[ch] = cell[ch][(0.20 * (cell[ch].len() - 1) as f64) as usize] as f64;
            }
            let u = -1.0 + 2.0 * (gx as f64 + 0.5) / GX as f64;
            let v = -1.0 + 2.0 * (gy as f64 + 0.5) / GY as f64;
            cells.push((u, v, vals));
        }
    }
    if cells.len() < 18 {
        diag.reason = format!("insufficient_cells:{}", cells.len());
        return Ok(diag);
    }
    let mut refs = [0f64; 3];
    for ch in 0..3 {
        let mut v: Vec<f64> = cells.iter().map(|c| c.2[ch]).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        refs[ch] = v[v.len() / 2];
    }
    let fit = match fit_background(&cells, refs) {
        Some(f) => f,
        None => {
            diag.reason = "fit_failed".to_string();
            return Ok(diag);
        }
    };
    diag.cells_used = fit.weights.iter().filter(|&&x| x >= 0.05).count();
    diag.cells_rejected = fit.weights.len() - diag.cells_used;
    diag.rms_before = fit.rms_before;
    diag.rms_after = fit.rms_after;
    if diag.cells_used < 14 {
        diag.reason = format!("too_many_rejected:{}", diag.cells_used);
        return Ok(diag);
    }
    // ---- 扣除梯度分量 ----
    // x 方向基分量预计算 (RBF 可分离), 逐行组合。
    let mut xu = vec![0f64; w as usize];
    let mut xrbf = vec![[0f64; 3]; w as usize];
    for x in 0..w as usize {
        let u = -1.0 + 2.0 * (x as f64 + 0.5) / w as f64;
        xu[x] = u;
        for (i, &cx) in RBF_CX.iter().enumerate() {
            xrbf[x][i] = (-(u - cx) * (u - cx) / (2.0 * RBF_SIGMA * RBF_SIGMA)).exp();
        }
    }
    let mut max_corr = 0f64;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut bands: [Vec<f32>; 3] = [
            band_f(st, p_img[0], w, y0, rows)?,
            band_f(st, p_img[1], w, y0, rows)?,
            band_f(st, p_img[2], w, y0, rows)?,
        ];
        let mb = if p_mask >= 0 {
            band_f(st, p_mask, w, y0, rows)?
        } else {
            Vec::new()
        };
        for ly in 0..rows as usize {
            let y = y0 as usize + ly;
            let v = -1.0 + 2.0 * (y as f64 + 0.5) / h as f64;
            let mut yrbf = [0f64; 2];
            for (i, &cy) in RBF_CY.iter().enumerate() {
                yrbf[i] = (-(v - cy) * (v - cy) / (2.0 * RBF_SIGMA * RBF_SIGMA)).exp();
            }
            let base = ly * w as usize;
            for x in 0..w as usize {
                let m = if p_mask >= 0 { mb[base + x] as f64 } else { 1.0 };
                if m <= 0.0 {
                    continue;
                }
                let u = xu[x];
                let b = [
                    1.0,
                    u,
                    v,
                    u * u,
                    u * v,
                    v * v,
                    xrbf[x][0] * yrbf[0],
                    xrbf[x][1] * yrbf[0],
                    xrbf[x][2] * yrbf[0],
                    xrbf[x][0] * yrbf[1],
                    xrbf[x][1] * yrbf[1],
                    xrbf[x][2] * yrbf[1],
                ];
                for ch in 0..3 {
                    let model: f64 = fit.coef[ch].iter().zip(b.iter()).map(|(c, t)| c * t).sum();
                    let corr = (STRENGTH * (model - fit.median[ch])).clamp(-CAP_FRAC, CAP_FRAC);
                    if corr.abs() > max_corr {
                        max_corr = corr.abs();
                    }
                    bands[ch][base + x] -= (corr * refs[ch] * m) as f32;
                }
            }
        }
        for ch in 0..3 {
            st.write_band_f(p_img[ch], y0, &bands[ch], rows)?;
        }
    }
    diag.max_corr_frac = max_corr;
    diag.effective = true;
    Ok(diag)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_cells(nebula: bool) -> Vec<(f64, f64, [f64; 3])> {
        let mut cells = Vec::new();
        for gy in 0..GY {
            for gx in 0..GX {
                let u = -1.0 + 2.0 * (gx as f64 + 0.5) / GX as f64;
                let v = -1.0 + 2.0 * (gy as f64 + 0.5) / GY as f64;
                // 背景 0.10 基座 + 梯度 (左上亮) + 穹顶
                let mut bg = 0.10 * (1.0 + 0.25 * u - 0.18 * v + 0.10 * (1.0 - u * u));
                if nebula {
                    // 中心星云团块: 格值抬升至多 +80% 基座
                    let d2 = u * u + v * v;
                    bg += 0.08 * (-d2 / 0.18).exp();
                }
                cells.push((u, v, [bg * 1.1, bg, bg * 0.9]));
            }
        }
        cells
    }

    #[test]
    fn gradient_recovered_flatness_improves() {
        let cells = synth_cells(false);
        let refs = [0.11, 0.10, 0.09];
        let fit = fit_background(&cells, refs).expect("fit");
        assert!(fit.rms_before > 0.08, "before {}", fit.rms_before);
        assert!(
            fit.rms_after < fit.rms_before * 0.35,
            "after {} before {}",
            fit.rms_after,
            fit.rms_before
        );
    }

    #[test]
    fn nebula_blob_not_eaten() {
        let cells = synth_cells(true);
        let refs = [0.11, 0.10, 0.09];
        let fit = fit_background(&cells, refs).expect("fit");
        // 中心模型扣除量应远小于星云抬升 (0.08/0.10=0.8 归一):
        // 只扣梯度分量, 中心 corr 绝对值 < 0.25。
        let center = model_at(&fit.coef[1], 0.0, 0.0) - fit.median[1];
        assert!(center.abs() < 0.25, "center corr {center}");
        // 星云格应被降权
        let rejected = fit.weights.iter().filter(|&&x| x < 0.5).count();
        assert!(rejected >= 2, "rejected {rejected}");
        assert!(fit.rms_after < fit.rms_before);
    }

    #[test]
    fn constant_field_no_correction() {
        let mut cells = Vec::new();
        for gy in 0..GY {
            for gx in 0..GX {
                let u = -1.0 + 2.0 * (gx as f64 + 0.5) / GX as f64;
                let v = -1.0 + 2.0 * (gy as f64 + 0.5) / GY as f64;
                cells.push((u, v, [0.11, 0.10, 0.09]));
            }
        }
        let fit = fit_background(&cells, [0.11, 0.10, 0.09]).expect("fit");
        for ch in 0..3 {
            for &(u, v) in &[(-1.0, -1.0), (0.0, 0.0), (1.0, 1.0)] {
                let corr = model_at(&fit.coef[ch], u, v) - fit.median[ch];
                assert!(corr.abs() < 0.01, "ch{ch} corr {corr}");
            }
        }
    }
}
