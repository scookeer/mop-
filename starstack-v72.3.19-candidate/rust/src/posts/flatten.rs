//! 粗网格拉平/光晕/梯度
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

/// 逐行随机访问缓存 (flatten 抽样用)。
struct RowCache<'a> {
    st: &'a mut BandStore,
    plane: i32,
    w: i32,
    y0: i32,
    rows: i32,
    buf: Vec<f32>,
}

impl<'a> RowCache<'a> {
    fn new(st: &'a mut BandStore, plane: i32, w: i32) -> RowCache<'a> {
        RowCache {
            st,
            plane,
            w,
            y0: -1,
            rows: 0,
            buf: Vec::new(),
        }
    }
    fn row(&mut self, y: i32) -> PRes<&[f32]> {
        const CHUNK: i32 = 128;
        if y < self.y0 || y >= self.y0 + self.rows {
            let y0 = (y / CHUNK) * CHUNK;
            let rows = CHUNK.min(self.st.height() - y0);
            self.buf = band_f(self.st, self.plane, self.w, y0, rows)?;
            self.y0 = y0;
            self.rows = rows;
        }
        let off = ((y - self.y0) * self.w) as usize;
        Ok(&self.buf[off..off + self.w as usize])
    }
}

/// 粗网格背景拉平 (S 版, 线性): 4×3 格 30 百分位 (stride 3 抽样), 校正钳制 ±35% ref。
/// sky 权重平面: None = 全图 1 (线性管线恒传 None)。
pub fn flatten_background_coarse_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_sky: Option<i32>,
    w: i32,
    h: i32,
) -> PRes<f64> {
    const GX: i32 = 4;
    const GY: i32 = 3;
    const STRIDE: i32 = 3;
    let mut cell = [[[0f64; 3]; GX as usize]; GY as usize];
    let mut valid = [[false; GX as usize]; GY as usize];
    let cap = ((w / GX + STRIDE - 1) / STRIDE + 2) * ((h / GY + STRIDE - 1) / STRIDE + 2);
    let mut sample: Vec<f32> = Vec::with_capacity(cap as usize);
    for gy in 0..GY {
        let y0 = gy * h / GY;
        let y1 = (gy + 1) * h / GY;
        for gx in 0..GX {
            let x0 = gx * w / GX;
            let x1 = (gx + 1) * w / GX;
            for c in 0..3 {
                sample.clear();
                // 线性管线恒以 skyW=None 调用 (LinearStacker 传 -1); p_sky 仅保留签名兼容。
                let _ = p_sky;
                let mut rc = RowCache::new(st, p_img[c], w);
                let mut y = y0;
                while y < y1 {
                    let row = rc.row(y)?.to_vec();
                    let mut x = x0;
                    while x < x1 {
                        if sample.len() >= cap as usize {
                            break;
                        }
                        sample.push(row[x as usize]);
                        x += STRIDE;
                    }
                    y += STRIDE;
                }
                drop(rc);
                if sample.len() < 100 {
                    continue;
                }
                sample.sort_by(|a, b| a.total_cmp(b));
                let n = sample.len();
                cell[gy as usize][gx as usize][c] = sample[(0.30 * (n - 1) as f64) as usize] as f64;
                if c == 0 {
                    valid[gy as usize][gx as usize] = true;
                }
            }
        }
    }
    let mut refr = [0f64; 3];
    for c in 0..3 {
        let mut vals: Vec<f64> = Vec::new();
        for gy in 0..GY as usize {
            for gx in 0..GX as usize {
                if valid[gy][gx] {
                    vals.push(cell[gy][gx][c]);
                }
            }
        }
        if vals.is_empty() {
            return Ok(0.0);
        }
        let med = median_of(&mut vals);
        refr[c] = med;
        for gy in 0..GY as usize {
            for gx in 0..GX as usize {
                if !valid[gy][gx] {
                    cell[gy][gx][c] = med;
                }
            }
        }
    }
    let mut sm = [[[0f64; 3]; GX as usize]; GY as usize];
    for gy in 0..GY {
        for gx in 0..GX {
            for c in 0..3 {
                let mut sum = 0f64;
                let mut nn = 0i32;
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let (xx, yy) = (gx + dx, gy + dy);
                        if xx < 0 || yy < 0 || xx >= GX || yy >= GY {
                            continue;
                        }
                        sum += cell[yy as usize][xx as usize][c];
                        nn += 1;
                    }
                }
                sm[gy as usize][gx as usize][c] = 0.5 * cell[gy as usize][gx as usize][c]
                    + 0.5 * (if nn > 0 { sum / nn as f64 } else { cell[gy as usize][gx as usize][c] });
            }
        }
    }
    // v68.39 深空档: 稳健平面拟合代替邻域平滑格值 (见 robust_plane_cells);
    // SF_DS_TEX=0 / SF_DS_TEX_FLAT=0 回旧口径逐字节不变。
    let pp = params::PostParams::from_env();
    if pp.ds.tex_part(params::DsTexPart::Flat) {
        for c in 0..3 {
            let mut grid = [[0f64; 4]; 3];
            for gy in 0..3 {
                for gx in 0..4 {
                    grid[gy][gx] = cell[gy][gx][c];
                }
            }
            if let Some(fit) = robust_plane_cells(&grid, refr[c]) {
                for gy in 0..3 {
                    for gx in 0..4 {
                        sm[gy][gx][c] = fit[gy][gx];
                    }
                }
            }
        }
    }
    if pp.misc.debug {
        for c in 0..3 {
            let cells: Vec<String> = (0..3)
                .map(|gy| {
                    (0..4)
                        .map(|gx| format!("{:.4}", cell[gy][gx][c] / refr[c].max(1e-9)))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect();
            let sms: Vec<String> = (0..3)
                .map(|gy| {
                    (0..4)
                        .map(|gx| format!("{:.4}", sm[gy][gx][c] / refr[c].max(1e-9)))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect();
            eprintln!(
                "[flat-cells] ch{} ref={:.5} cell/ref=[{}] corr_ref=[{}] ds_tex_flat={}",
                c,
                refr[c],
                cells.join(" | "),
                sms.join(" | "),
                pp.ds.tex_part(params::DsTexPart::Flat)
            );
        }
    }
    // v68.39: SF_DS_TEX_FLAT_SCALE 缩放深空档拉平修正量 (默认 0.5;
    // 消融 flat0: field Y 56.1->44.7/wing 64.5->60.5 贴 Siril 43.9/60.0,
    // core-field 55.8->67.6 过冲 Siril 63.3, 故半量修正+稳健平面)。
    // v68.34 合并交互 (M42 亮天空门 x NGC 穹顶门): 两线对拉平
    // 方向相反——M42 (corr 偏差 0.066) 亮天空全关治 field 灰抬,
    // NGC7000 (偏差 0.335, 同为亮天空) 关拉平使穹顶更糟
    // (neb-bg 89->110)、须升至 0.625。以 dome_dev 分流:
    // 亮天空且偏差 <=0.14 全关 (M42 定版), 偏差 >=0.30 取
    // ds_flat_scale (NGC 定版 0.625), 中间 smoothstep 淡出全关
    // 防跳变; 非亮天空 ds_flat_scale (M45 偏差 0.11 -> 0.5 不变)。
    // SF_DS_DOME=0 回 M42 线口径 (亮 0 / 非亮 0.5)。
    let dome_dev = (0..3)
        .flat_map(|c| {
            (0..3).flat_map(move |gy| {
                (0..4).map(move |gx| (sm[gy][gx][c] / refr[c].max(1e-9) - 1.0).abs())
            })
        })
        .fold(0f64, f64::max);
    let fscale = if pp.ds.tex_part(params::DsTexPart::Flat) {
        pp.ds
            .tex_flat_scale
            .unwrap_or_else(|| {
                if pp.ds.dome_off {
                    if ds_bright() { 0.0 } else { 0.5 }
                } else if ds_bright() {
                    let t = ((dome_dev - 0.14) / 0.16).clamp(0.0, 1.0);
                    ds_flat_scale(dome_dev) * (t * t * (3.0 - 2.0 * t))
                } else {
                    ds_flat_scale(dome_dev)
                }
            })
            .clamp(0.0, 1.0)
    } else {
        1.0
    };
    if pp.misc.debug {
        eprintln!("[ds-dome-flat] dome_dev={:.3} fscale={:.3} bright={}", dome_dev, fscale, ds_bright());
    }
    let mut max_corr = 0f64;
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, y0, rows)?;
        }
        let mut dirty = false;
        for ly in 0..rows as usize {
            let y = y0 + ly as i32;
            let fy = clamp_d((y as f64 + 0.5) * GY as f64 / h as f64 - 0.5, 0.0, (GY - 1) as f64);
            let gy0 = fy.floor() as i32;
            let gy1 = (GY - 1).min(gy0 + 1);
            let ty = fy - gy0 as f64;
            let base = ly * w as usize;
            for x in 0..w {
                let fx = clamp_d(
                    (x as f64 + 0.5) * GX as f64 / w as f64 - 0.5,
                    0.0,
                    (GX - 1) as f64,
                );
                let gx0 = fx.floor() as i32;
                let gx1 = (GX - 1).min(gx0 + 1);
                let tx = fx - gx0 as f64;
                for c in 0..3 {
                    let s = (sm[gy0 as usize][gx0 as usize][c] * (1.0 - tx)
                        + sm[gy0 as usize][gx1 as usize][c] * tx)
                        * (1.0 - ty)
                        + (sm[gy1 as usize][gx0 as usize][c] * (1.0 - tx)
                            + sm[gy1 as usize][gx1 as usize][c] * tx)
                            * ty;
                    let lim = 0.35 * refr[c].abs();
                    let corr = clamp_d(s - refr[c], -lim, lim) * fscale;
                    if corr.abs() > max_corr {
                        max_corr = corr.abs();
                    }
                    if corr != 0.0 {
                        bands[c][base + x as usize] -= corr as f32;
                        dirty = true;
                    }
                }
            }
        }
        if dirty {
            for c in 0..3 {
                st.write_band_f(p_img[c], y0, &bands[c], rows)?;
            }
        }
    }
    Ok(max_corr)
}

/// 去天光 (标准/强): 按 256px 网格估计平滑背景 (各通道 30 百分位, 3×3 中值 +
/// 均值), 做加性减除 `v - amount*(背景 - 目标)`; 目标为中性灰, 亮度是背景
/// 中位的 `keep` 倍。能去掉不成平面的光晕和暗角, 同时中和偏色; 加性修正
/// 不放大噪声。返回 `keep` (调性映射按它保持原曝光, 天空因此变暗)。
pub fn flatten_sky_glow_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    amount: f64,
    keep: f64,
) -> PRes<f64> {
    const CELL: i32 = 256;
    let (gw, gh) = (((w + CELL - 1) / CELL).max(1), ((h + CELL - 1) / CELL).max(1));
    let (cw, ch) = (w as f64 / gw as f64, h as f64 / gh as f64);
    let mut model: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for c in 0..3 {
        let mut raw = vec![0f32; (gw * gh) as usize];
        for gy in 0..gh {
            let (y0, y1) = (gy * h / gh, (gy + 1) * h / gh);
            let band = band_f(st, p_img[c], w, y0, y1 - y0)?;
            for gx in 0..gw {
                let (x0, x1) = (gx * w / gw, (gx + 1) * w / gw);
                let mut v = Vec::new();
                for y in (0..y1 - y0).step_by(3) {
                    for x in (x0..x1).step_by(3) {
                        v.push(band[(y * w + x) as usize]);
                    }
                }
                let k = (v.len() - 1) * 3 / 10;
                raw[(gy * gw + gx) as usize] = *v.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1;
            }
        }
        let filt = |src: &[f32], median: bool| -> Vec<f32> {
            let mut out = vec![0f32; src.len()];
            for gy in 0..gh {
                for gx in 0..gw {
                    let mut v = Vec::with_capacity(9);
                    for yy in (gy - 1).max(0)..(gy + 2).min(gh) {
                        for xx in (gx - 1).max(0)..(gx + 2).min(gw) {
                            v.push(src[(yy * gw + xx) as usize]);
                        }
                    }
                    v.sort_by(|a, b| a.total_cmp(b));
                    out[(gy * gw + gx) as usize] = if median {
                        v[v.len() / 2]
                    } else {
                        v.iter().sum::<f32>() / v.len() as f32
                    };
                }
            }
            out
        };
        model[c] = filt(&filt(&raw, true), false);
    }
    let mut lum: Vec<f32> = (0..(gw * gh) as usize)
        .map(|i| 0.299 * model[0][i] + 0.587 * model[1][i] + 0.114 * model[2][i])
        .collect();
    lum.sort_by(|a, b| a.total_cmp(b));
    let med = lum[lum.len() / 2];
    if !(med > 0.0) {
        return Ok(1.0);
    }
    let target = keep as f32 * med;
    let amount = amount as f32;
    // 网格坐标 (单元中心), 边缘半格按最外两格线性外推
    let axis = |p: i32, cell: f64, n: i32| -> (usize, usize, f32) {
        if n < 2 {
            return (0, 0, 0.0);
        }
        let f = (p as f64 + 0.5) / cell - 0.5;
        let i = (f.floor() as i32).clamp(0, n - 2);
        (i as usize, i as usize + 1, (f - i as f64).clamp(-0.5, 1.5) as f32)
    };
    const BAND: i32 = 256;
    let xs: Vec<(usize, usize, f32)> = (0..w).map(|x| axis(x, cw, gw)).collect();
    for c in 0..3 {
        let m = &model[c];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut band = band_f(st, p_img[c], w, y0, rows)?;
            for ly in 0..rows {
                let (j0, j1, ty) = axis(y0 + ly, ch, gh);
                let base = (ly * w) as usize;
                for (x, &(i0, i1, tx)) in xs.iter().enumerate() {
                    let g = gw as usize;
                    let top = m[j0 * g + i0] + (m[j0 * g + i1] - m[j0 * g + i0]) * tx;
                    let bot = m[j1 * g + i0] + (m[j1 * g + i1] - m[j1 * g + i0]) * tx;
                    let bg = top + (bot - top) * ty;
                    let v = band[base + x];
                    if v > 0.0 {
                        band[base + x] = (v - amount * (bg - target)).max(0.3 * v);
                    }
                }
            }
            st.write_band_f(p_img[c], y0, &band, rows)?;
        }
        crate::progress::check();
    }
    Ok(keep)
}

/// 天空梯度拉平 (S 版, 线性): 鲁棒平面拟合, 校正钳制 ±75% 背景亮度, 按蒙版权重施加。
pub fn flatten_sky_gradient_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_sky: i32,
    w: i32,
    h: i32,
    p_fg: i32, // >=0: 剪影前景因子 (v68.23: 高出地平线的前景不进梯度采样/校正)
) -> PRes<()> {
    let cell = 64i32;
    let gw = (w + cell - 1) / cell;
    let gh = (h + cell - 1) / cell;
    let gc = (gw * gh) as usize;
    let mut sum = [vec![0f64; gc], vec![0f64; gc], vec![0f64; gc]];
    let mut wsum = vec![0f64; gc];
    const BAND: i32 = 256;
    let pp = params::PostParams::from_env();
    let legacy_flat = pp.misc.flat_legacy;
    let sample_min_sw = if legacy_flat { 0.5 } else { 0.85 };
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let sky = band_f(st, p_sky, w, y0, rows)?;
        let fg = if p_fg >= 0 { band_f(st, p_fg, w, y0, rows)? } else { Vec::new() };
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, y0, rows)?;
        }
        for ly in 0..rows as usize {
            let y = y0 + ly as i32;
            let gy = y / cell;
            let base = ly * w as usize;
            for x in 0..w as usize {
                let mut sw = sky[base + x];
                if p_fg >= 0 {
                    sw *= 1.0 - fg[base + x].clamp(0.0, 1.0);
                }
                if sw < sample_min_sw {
                    continue;
                }
                let gi = (gy * gw + x as i32 / cell) as usize;
                for c in 0..3 {
                    sum[c][gi] += sw as f64 * bands[c][base + x] as f64;
                }
                wsum[gi] += sw as f64;
            }
        }
    }
    let mut cell_idx: Vec<usize> = Vec::new();
    for gi in 0..gc {
        if wsum[gi] > (cell * cell) as f64 * 0.15 {
            cell_idx.push(gi);
        }
    }
    let m = cell_idx.len();
    if m < 8 {
        return Ok(());
    }
    let mut cx = vec![0f64; m];
    let mut cy = vec![0f64; m];
    let mut cwgt = vec![0f64; m];
    let mut val = [vec![0f64; m], vec![0f64; m], vec![0f64; m]];
    for i in 0..m {
        let gi = cell_idx[i];
        let gx = (gi as i32) % gw;
        let gy = (gi as i32) / gw;
        cx[i] = ((gx as f64 + 0.5) * cell as f64) / w as f64 * 2.0 - 1.0;
        cy[i] = ((gy as f64 + 0.5) * cell as f64) / h as f64 * 2.0 - 1.0;
        cwgt[i] = wsum[gi];
        for c in 0..3 {
            val[c][i] = sum[c][gi] / wsum[gi];
        }
    }
    let mut plane = [[0f64; 3]; 3];
    let mut base_col = [0f64; 3];
    for c in 0..3 {
        match fit_plane_robust(&cx, &cy, &val[c], &cwgt) {
            Some(p) => plane[c] = p,
            None => return Ok(()),
        }
        let mut pv: Vec<f64> = (0..m)
            .map(|i| plane[c][0] + plane[c][1] * cx[i] + plane[c][2] * cy[i])
            .collect();
        pv.sort_by(|a, b| a.total_cmp(b));
        base_col[c] = pv[m / 2];
    }
    let base_lum = 0.299 * base_col[0] + 0.587 * base_col[1] + 0.114 * base_col[2];
    // R56: 默认收紧梯度校正上限 (±35% 背景亮度), 防止近地平线辉光区被过度扣除成黑带。
    // 如需旧版 ±75% 激进校正可设 SF_FLAT_LEGACY=1。
    let lim = (if legacy_flat { 0.75 } else { 0.35 }) * base_lum.abs();
    // v68.24: 地景梯度校正默认半强度 (全强度洗淡银河带对比, 消融
    // grad0 时 mw/暗比 1.73->2.10); SF_GRAD_AMT=1 回旧口径, =0 关。
    let grad_amt: f64 = pp.misc.grad_amt.unwrap_or(0.5);
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let sky = band_f(st, p_sky, w, y0, rows)?;
        let fg = if p_fg >= 0 { band_f(st, p_fg, w, y0, rows)? } else { Vec::new() };
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, y0, rows)?;
        }
        let mut dirty = false;
        for ly in 0..rows as usize {
            let y = y0 + ly as i32;
            let yn = (y as f64 + 0.5) / h as f64 * 2.0 - 1.0;
            let base = ly * w as usize;
            for x in 0..w as usize {
                let sw = sky[base + x];
                if sw <= 0.001 {
                    continue;
                }
                let xn = (x as f64 + 0.5) / w as f64 * 2.0 - 1.0;
                // R56: 蒙版过渡带按 sw^2 渐隐，且单像素扣除不得压低到中位天空亮度的 55% 以下，
                // 彻底避免地平线上方出现比山体更暗的亮度反转/斑驳黑带。
                let mut eff_w = grad_amt * if legacy_flat { sw as f64 } else { (sw as f64) * (sw as f64) };
                if p_fg >= 0 {
                    eff_w *= 1.0 - fg[base + x].clamp(0.0, 1.0) as f64;
                }
                for c in 0..3 {
                    let mut corr = clamp_d(
                        plane[c][0] + plane[c][1] * xn + plane[c][2] * yn - base_col[c],
                        -lim,
                        lim,
                    );
                    if !legacy_flat && corr > 0.0 {
                        let floor_c = 0.55 * base_col[c].max(0.0);
                        let max_sub = (bands[c][base + x] as f64 - floor_c).max(0.0);
                        if corr > max_sub {
                            corr = max_sub;
                        }
                    }
                    bands[c][base + x] -= (eff_w * corr) as f32;
                }
                dirty = true;
            }
        }
        if dirty {
            for c in 0..3 {
                st.write_band_f(p_img[c], y0, &bands[c], rows)?;
            }
        }
    }
    Ok(())
}

