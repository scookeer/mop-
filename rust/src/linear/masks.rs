//! 保护蒙版、地景剪影与 16 位快照。

use super::*;

// ================= 组装辅助 =================

pub(super) fn build_gamma8_lut() -> [f32; 4097] {
    let mut lut = [0f32; 4097];
    for i in 0..lut.len() {
        let v = i as f64 / 4096.0;
        let s = if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        lut[i] = (s * 255.0) as f32;
    }
    lut
}

pub(super) fn gamma8(lut: &[f32; 4097], v: f64) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    if v >= 1.0 {
        return 255.0;
    }
    let x = v * 4096.0;
    let i = x as i32;
    let f = (x - i as f64) as f32;
    lut[i as usize] * (1.0 - f) + lut[(i + 1) as usize] * f
}

pub(super) fn lum_of(p: i32) -> f32 {
    0.299 * ((p >> 16) & 0xFF) as f32 + 0.587 * ((p >> 8) & 0xFF) as f32 + 0.114 * (p & 0xFF) as f32
}

/// 星点 + 流星保护掩膜 (S 版): 星点圆盘 ∪ 流星/弱掩膜, 半径 1 膨胀。
pub(super) fn build_protect_mask_s(
    store: &mut BandStore,
    stars: &[Star],
    p_meteor: i32,
    p_weak: i32,
    w: i32,
    h: i32,
) -> LRes<i32> {
    let p_out = store.alloc_zeroed(U8)?;
    const BAND: i32 = 256;
    const HALO: i32 = 1;
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let sy0 = (y0 - HALO).max(0);
        let sy1 = (y1 + HALO).min(h);
        let sh = sy1 - sy0;
        let mut raw = vec![0u8; (sh * w) as usize];
        if p_meteor >= 0 {
            let mb = posts::band_b(store, p_meteor, w, sy0, sh)?;
            raw.copy_from_slice(&mb);
        }
        if p_weak >= 0 {
            let wb = posts::band_b(store, p_weak, w, sy0, sh)?;
            for j in 0..wb.len() {
                if wb[j] != 0 {
                    raw[j] = 1;
                }
            }
        }
        for s in stars {
            let rad = (((s.area as f64 / std::f64::consts::PI).sqrt().ceil() as i32) + 1)
                .clamp(2, 8);
            let xa = ((s.x as i32) - rad).max(0);
            let xb = ((s.x as i32) + rad).min(w - 1);
            let ya = ((s.y as i32) - rad).max(0);
            let yb = ((s.y as i32) + rad).min(h - 1);
            if yb < sy0 || ya >= sy1 {
                continue;
            }
            for y in ya.max(sy0)..=yb.min(sy1 - 1) {
                for x in xa..=xb {
                    let dx = x as f64 - s.x as f64;
                    let dy = y as f64 - s.y as f64;
                    if dx * dx + dy * dy <= (rad * rad) as f64 {
                        raw[((y - sy0) * w + x) as usize] = 1;
                    }
                }
            }
        }
        let rows = y1 - y0;
        let mut out = vec![0u8; (rows * w) as usize];
        for y in y0..y1 {
            let base = ((y - y0) * w) as usize;
            for x in 0..w as usize {
                let mut v = false;
                'scan: for dy in -1..=1 {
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
                        if raw[b2 + xx as usize] != 0 {
                            v = true;
                            break 'scan;
                        }
                    }
                }
                out[base + x] = if v { 1 } else { 0 };
            }
        }
        store.write_band_b(p_out, y0, &out, rows)?;
    }
    Ok(p_out)
}

/// gaussianBlur31 的带式版 (水平逐行 + 垂直 halo 15), 结果写回 p_src。
pub(super) fn gauss31_banded(store: &mut BandStore, p_src: i32, p_tmp: i32, w: i32, h: i32) -> LRes<()> {
    // R38 收紧羽化半径 (sigma 5.0 -> 2.8), 避免暗地景蒙版向亮天空外溢形成“黑雾”晕边。
    let r = 9i32;
    let sigma = 2.8f64;
    let mut kernel = [0f32; 19];
    let mut ksum = 0f64;
    for i in -r..=r {
        kernel[(i + r) as usize] = (-((i * i) as f64) / (2.0 * sigma * sigma)).exp() as f32;
        ksum += kernel[(i + r) as usize] as f64;
    }
    for i in 0..kernel.len() {
        kernel[i] = (kernel[i] as f64 / ksum) as f32;
    }
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let input = posts::band_f(store, p_src, w, y0, rows)?;
        let mut out = vec![0f32; input.len()];
        for ly in 0..rows as usize {
            let base = ly * w as usize;
            for x in 0..w as usize {
                let mut acc = 0f32;
                for k in -r..=r {
                    let xx = (x as i32 + k).clamp(0, w - 1);
                    acc += kernel[(k + r) as usize] * input[base + xx as usize];
                }
                out[base + x] = acc;
            }
        }
        store.write_band_f(p_tmp, y0, &out, rows)?;
    }
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let sy0 = (y0 - r).max(0);
        let sy1 = (y1 + r).min(h);
        let input = posts::band_f(store, p_tmp, w, sy0, sy1 - sy0)?;
        let rows = y1 - y0;
        let mut out = vec![0f32; (rows * w) as usize];
        for y in y0..y1 {
            let base = ((y - y0) * w) as usize;
            for x in 0..w as usize {
                let mut acc = 0f32;
                for k in -r..=r {
                    let yy = (y + k).clamp(0, h - 1);
                    acc += kernel[(k + r) as usize] * input[((yy - sy0) * w) as usize + x];
                }
                out[base + x] = acc;
            }
        }
        store.write_band_f(p_src, y0, &out, rows)?;
    }
    Ok(())
}

/// SkyMask.rasterize 的带式版: 返回 FP32 蒙版平面 (1=天空)。
pub(super) fn rasterize_mask_s(
    store: &mut BandStore,
    m: &Model,
    offset_px: i32,
    feather_px: f32,
    w: i32,
    h: i32,
) -> LRes<i32> {
    let p_mask = store.alloc(F32)?;
    const BAND: i32 = 256;
    if m.all_sky {
        let ones = vec![1f32; (BAND * w) as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            store.write_band_f(p_mask, y0, &ones[..(rows * w) as usize], rows)?;
        }
        return Ok(p_mask);
    }
    if let Some(cell_mask) = m.cell_mask.as_ref().filter(|_| crate::skymask::legacy_cell_mask_enabled()) {
        let cell = m.cell;
        let (gw, gh) = (m.gw, m.gh);
        let off_cells = offset_px as f32 / cell as f32;
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut band = vec![0f32; (rows * w) as usize];
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                let fy = (y as f32 + 0.5) / cell as f32 - 0.5 - off_cells;
                let y1 = fy.floor() as i32;
                let wy = fy - y1 as f32;
                let y1c = y1.clamp(0, gh - 1);
                let y2c = (y1 + 1).clamp(0, gh - 1);
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let fx = (x as f32 + 0.5) / cell as f32 - 0.5;
                    let x1 = fx.floor() as i32;
                    let wx = fx - x1 as f32;
                    let x1c = x1.clamp(0, gw - 1);
                    let x2c = (x1 + 1).clamp(0, gw - 1);
                    let v00 = cell_mask[(y1c * gw + x1c) as usize];
                    let v01 = cell_mask[(y1c * gw + x2c) as usize];
                    let v10 = cell_mask[(y2c * gw + x1c) as usize];
                    let v11 = cell_mask[(y2c * gw + x2c) as usize];
                    band[base + x] = (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy)
                        + (v10 * (1.0 - wx) + v11 * wx) * wy;
                }
            }
            store.write_band_f(p_mask, y0, &band, rows)?;
        }
        let p_tmp = store.alloc(F32)?;
        gauss31_banded(store, p_mask, p_tmp, w, h)?;
        store.free_plane(p_tmp);
        return Ok(p_mask);
    }
    let half = (feather_px / 2.0).max(1.0);
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut band = vec![0f32; (rows * w) as usize];
        for x in 0..w as usize {
            let hor = m.horizon[x] + offset_px as f32;
            let y_top = ((hor - half).floor() as i32).max(0);
            let y_bot = ((hor + half).ceil() as i32).min(h - 1);
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                let v = if y < y_top {
                    1.0
                } else if y > y_bot {
                    0.0
                } else {
                    let mut t = (hor + half - y as f32) / (2.0 * half);
                    t = t.clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                };
                band[ly * w as usize + x] = v;
            }
        }
        store.write_band_f(p_mask, y0, &band, rows)?;
    }
    Ok(p_mask)
}

/// SkyMask.carveSilhouettes 的带式版。
/// R47: 带式版像素级山脊轮廓贴合 (与 skymask::snap_ridge_horizon 逻辑完全一致)。
fn snap_ridge_horizon_s(
    store: &mut BandStore,
    p_mask: i32,
    p_base: i32,
    m: &Model,
    offset_px: i32,
    feather_px: f32,
    w: i32,
    h: i32,
) -> LRes<()> {
    const BAND: i32 = 256;
    let mut h_sorted = m.horizon.clone();
    h_sorted.sort_by(|a, b| a.total_cmp(b));
    let med_h = h_sorted[(w / 2) as usize];

    let sky_y0 = ((med_h - 0.25 * (h as f32)) as i32).clamp(0, h - 1);
    let sky_y1 = ((med_h - 0.10 * (h as f32)) as i32).clamp(sky_y0, h - 1);
    let gnd_y0 = ((med_h + 0.08 * (h as f32)) as i32).clamp(0, h - 1);
    let gnd_y1 = ((med_h + 0.28 * (h as f32)) as i32).clamp(gnd_y0, h - 1);
    let step_x = (w / 128).max(1) as usize;
    let step_y = (h / 160).max(1);

    let mut gnd_vals = Vec::with_capacity(2048);
    let mut col_sky_sum = vec![0f64; w as usize];
    let mut col_sky_cnt = vec![0u32; w as usize];
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let y_hi = y0 + rows - 1;
        let in_sky = y_hi >= sky_y0 && y0 <= sky_y1;
        let in_gnd = y_hi >= gnd_y0 && y0 <= gnd_y1;
        if !in_sky && !in_gnd {
            continue;
        }
        let band = posts::band_i(store, p_base, w, y0, rows)?;
        for ly in 0..rows as usize {
            let y = y0 + ly as i32;
            if y % step_y != 0 {
                continue;
            }
            let base = ly * w as usize;
            if y >= sky_y0 && y <= sky_y1 {
                for x in 0..w as usize {
                    col_sky_sum[x] += lum_of(band[base + x]) as f64;
                    col_sky_cnt[x] += 1;
                }
            }
            if y >= gnd_y0 && y <= gnd_y1 {
                let mut x = 0usize;
                while x < w as usize {
                    gnd_vals.push(lum_of(band[base + x]));
                    x += step_x;
                }
            }
        }
    }
    if gnd_vals.is_empty() {
        return Ok(());
    }
    let mut col_sky = vec![0f32; w as usize];
    for x in 0..w as usize {
        if col_sky_cnt[x] > 0 {
            col_sky[x] = (col_sky_sum[x] / col_sky_cnt[x] as f64) as f32;
        }
    }
    let mut sky_sorted = col_sky.clone();
    sky_sorted.sort_by(|a, b| a.total_cmp(b));
    let sky_med = sky_sorted[(w / 2) as usize];
    gnd_vals.sort_by(|a, b| a.total_cmp(b));
    let gnd_p25 = gnd_vals[gnd_vals.len() / 4];
    if sky_med - gnd_p25 < 8.0 {
        return Ok(());
    }
    let sky_hw = (w / 18).max(12) as i32;
    let sky_cap = sky_med * 1.15;
    let sky_flr = gnd_p25 + (sky_med - gnd_p25) * 0.45;
    let mut local_sky = vec![sky_med; w as usize];
    for x in 0..w as usize {
        let mut acc = 0f64;
        let mut cnt = 0u32;
        let k0 = (x as i32 - sky_hw).max(0) as usize;
        let k1 = (x as i32 + sky_hw).min(w - 1) as usize;
        for xx in k0..=k1 {
            acc += col_sky[xx] as f64;
            cnt += 1;
        }
        let v = if cnt > 0 { (acc / cnt as f64) as f32 } else { sky_med };
        local_sky[x] = v.clamp(sky_flr, sky_cap);
    }

    // R51: 与 skymask::snap_ridge_horizon 同步: DP 全局最优连续山脊线 (SF_DP_HORIZON=0 回退 R50)
    let sm: Vec<f32> = if crate::skymask::dp_horizon_enabled() {
        let y_start = ((med_h - 0.14 * (h as f32)) as i32).clamp(0, h - 1);
        let y_end = ((med_h + 0.14 * (h as f32)) as i32).clamp(y_start, h - 1);
        let strip_h = (y_end - y_start + 1).max(1) as usize;
        let step_x = (w / 240).clamp(2, 6) as usize;
        let gw_dp = (w as usize + step_x - 1) / step_x;
        let mut strip_lum = vec![0f32; strip_h * gw_dp];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let y_hi = y0 + rows - 1;
            if y_hi < y_start || y0 > y_end {
                continue;
            }
            let band = posts::band_i(store, p_base, w, y0, rows)?;
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                if y < y_start || y > y_end {
                    continue;
                }
                let ry = (y - y_start) as usize;
                let row = ly * w as usize;
                for gx in 0..gw_dp {
                    let x = (gx * step_x).min(w as usize - 1);
                    strip_lum[ry * gw_dp + gx] = lum_of(band[row + x]);
                }
            }
        }
        crate::skymask::dp_ridge_curve_from_lum(
            |x, y| {
                let ry = (y - y_start).clamp(0, strip_h as i32 - 1) as usize;
                let gx = ((x as usize) / step_x).min(gw_dp - 1);
                strip_lum[ry * gw_dp + gx]
            },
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
        let mut ridge = vec![y_end as f32; w as usize];
        let mut found = vec![false; w as usize];
        let mut dark_run = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let y_hi = y0 + rows - 1;
            if y_hi < y_start || y0 > y_end {
                continue;
            }
            let band = posts::band_i(store, p_base, w, y0, rows)?;
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                if y < y_start || y > y_end {
                    continue;
                }
                let base = ly * w as usize;
                for x in 0..w as usize {
                    if found[x] {
                        continue;
                    }
                    let thr = gnd_p25 + 0.28 * (local_sky[x] - gnd_p25);
                    if lum_of(band[base + x]) < thr {
                        dark_run[x] += 1;
                        if dark_run[x] >= solid_win {
                            ridge[x] = (y - solid_win + 1) as f32;
                            found[x] = true;
                        }
                    } else {
                        dark_run[x] = 0;
                    }
                }
            }
        }
        let mut r_mid = ridge.clone();
        r_mid.sort_by(|a, b| a.total_cmp(b));
        let ridge_med = r_mid[(w / 2) as usize];
        let edge_tol_up = 0.055 * (h as f32);
        for v in &mut ridge {
            if *v < ridge_med - edge_tol_up {
                *v = ridge_med - edge_tol_up;
            }
        }
        let mut med = vec![0f32; w as usize];
        let mut nb = [0f32; 9];
        for x in 0..w as usize {
            let mut n = 0usize;
            for k in -4..=4i32 {
                let xx = (x as i32 + k).clamp(0, w - 1) as usize;
                nb[n] = ridge[xx];
                n += 1;
            }
            nb.sort_by(|a, b| a.total_cmp(b));
            med[x] = nb[n / 2];
        }
        let mut out = vec![0f32; w as usize];
        for x in 0..w as usize {
            let mut acc = 0f32;
            let mut cnt = 0f32;
            for k in -3..=3i32 {
                let xx = (x as i32 + k).clamp(0, w - 1) as usize;
                acc += med[xx];
                cnt += 1.0;
            }
            out[x] = acc / cnt;
        }
        out
    };

    let half = (feather_px / 2.0).max(1.0);
    let off = offset_px as f32;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut band = vec![0f32; (rows * w) as usize];
        for x in 0..w as usize {
            let hor = sm[x] + off;
            let y_top = ((hor - half).floor() as i32).max(0);
            let y_bot = ((hor + half).ceil() as i32).min(h - 1);
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                let v = if y < y_top {
                    1.0
                } else if y > y_bot {
                    0.0
                } else {
                    let mut t = (hor + half - (y as f32)) / (2.0 * half);
                    t = t.clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                };
                band[ly * w as usize + x] = v;
            }
        }
        store.write_band_f(p_mask, y0, &band, rows)?;
    }
    Ok(())
}

pub(super) fn carve_silhouettes_s(
    store: &mut BandStore,
    p_mask: i32,
    p_base: i32,
    m: &Model,
    offset_px: i32,
    feather_px: f32,
    w: i32,
    h: i32,
) -> LRes<()> {
    if m.all_sky {
        return Ok(());
    }
    if !crate::skymask::legacy_cell_mask_enabled() {
        return snap_ridge_horizon_s(store, p_mask, p_base, m, offset_px, feather_px, w, h);
    }
    let off = offset_px as f32;
    const BAND: i32 = 256;
    let mut samples = vec![0f32; (w * 61) as usize];
    let mut cnt = vec![0i32; w as usize];
    let mut y1s = vec![0i32; w as usize];
    let mut y2s = vec![0i32; w as usize];
    for x in 0..w as usize {
        let mut y1 = (m.horizon[x] + off - 260.0) as i32;
        let mut y2 = (m.horizon[x] + off - 140.0) as i32;
        y1 = y1.max(0);
        y2 = (h - 1).min(y1.max(y2));
        y1s[x] = y1;
        y2s[x] = y2;
    }
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let band = posts::band_i(store, p_base, w, y0, rows)?;
        for ly in 0..rows as usize {
            let y = y0 + ly as i32;
            let base = ly * w as usize;
            for x in 0..w as usize {
                if y < y1s[x] || y > y2s[x] {
                    continue;
                }
                if ((y - y1s[x]) & 1) != 0 {
                    continue;
                }
                if cnt[x] >= 61 {
                    continue;
                }
                samples[x * 61 + cnt[x] as usize] = lum_of(band[base + x]);
                cnt[x] += 1;
            }
        }
    }
    let mut sky_lvl = vec![0f32; w as usize];
    let mut slope = vec![0f32; w as usize];
    let mut tmp = [0f32; 61];
    for x in 0..w as usize {
        let n = cnt[x] as usize;
        if n == 0 {
            sky_lvl[x] = 255.0;
            continue;
        }
        tmp[..n].copy_from_slice(&samples[x * 61..x * 61 + n]);
        tmp[..n].sort_by(|a, b| a.total_cmp(b));
        sky_lvl[x] = tmp[n / 2];
        if n >= 16 {
            // 采样带上下半中位差 / 半带中心距 (样本步长 2px, 距 = n px)
            let half = n / 2;
            let mut up = samples[x * 61..x * 61 + half].to_vec();
            let mut lo = samples[x * 61 + half..x * 61 + n].to_vec();
            up.sort_by(|a, b| a.total_cmp(b));
            lo.sort_by(|a, b| a.total_cmp(b));
            slope[x] = (lo[lo.len() / 2] - up[up.len() / 2]) / (n as f32);
        }
    }
    // 梯度外推 (仅假星门控场景, 见 skymask 三角修复): 核下天空
    // 向山脊陡降时固定阈值把正常天空雕成冻结三角; 阈值按采样
    // 带斜率随 y 外推, 斜率缓或未门控时恒 0, 行为不变。
    let mut slope_sm = vec![0f32; w as usize];
    if m.boundary_fill && crate::skymask::triangle_fix_enabled() {
        for x in 0..w as usize {
            let mut nb = [0f32; 17];
            let mut n = 0usize;
            for k in -8..=8i32 {
                let xx = (x as i32 + k).clamp(0, w - 1);
                nb[n] = slope[xx as usize];
                n += 1;
            }
            nb.sort_by(|a, b| a.total_cmp(b));
            let v = nb[n / 2];
            slope_sm[x] = if v < -0.03 { v.max(-0.12) } else { 0.0 };
        }
    }
    let mut sm = vec![0f32; w as usize];
    let mut nb = [0f32; 17];
    for x in 0..w as usize {
        let mut n = 0usize;
        for k in -8..=8 {
            let xx = (x as i32 + k).clamp(0, w - 1);
            nb[n] = sky_lvl[xx as usize];
            n += 1;
        }
        nb.sort_by(|a, b| a.total_cmp(b));
        sm[x] = nb[n / 2];
    }
    // R43: 与 skymask.rs 同步: 全宽天光中位上限 + 收紧雕刻带 (220 -> 96)。
    let mut g_sorted = sm.clone();
    g_sorted.sort_by(|a, b| a.total_cmp(b));
    let g_cap = if !g_sorted.is_empty() { g_sorted[g_sorted.len() / 2] * 1.12 } else { 255.0 };
    for v in &mut sm {
        if *v > g_cap { *v = g_cap; }
    }
    let band_up = 96i32;
    let mut y_tops = vec![0i32; w as usize];
    let mut y_bots = vec![0i32; w as usize];
    let mut thrs = vec![0f32; w as usize];
    for x in 0..w as usize {
        // R38: 自适应雕刻阈值, 避免银河采样带偏亮时在山脊上方雕出暗雾缺口。
        thrs[x] = sm[x] - 10.0f32.max(sm[x] * 0.42);
        y_tops[x] = (((m.horizon[x] + off) as i32) - band_up).max(0);
        y_bots[x] = ((m.horizon[x] + off + feather_px + 8.0) as i32).min(h - 1);
    }
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut mask = posts::band_f(store, p_mask, w, y0, rows)?;
        let base = posts::band_i(store, p_base, w, y0, rows)?;
        let mut dirty = false;
        for ly in 0..rows as usize {
            let y = y0 + ly as i32;
            let b = ly * w as usize;
            for x in 0..w as usize {
                if y < y_tops[x] || y > y_bots[x] {
                    continue;
                }
                let j = b + x;
                if mask[j] <= 0.001 {
                    continue;
                }
                let lum = lum_of(base[j]);
                let thr_y = (thrs[x] + slope_sm[x]
                    * ((y as f32) - (m.horizon[x] + off - 200.0)).max(0.0))
                    .max(thrs[x] - crate::skymask::triangle_carve_drop());
                let mut f = (lum - (thr_y - 6.0)) / 12.0;
                f = f.clamp(0.0, 1.0);
                if f < 1.0 {
                    mask[j] *= f * f * (3.0 - 2.0 * f);
                    dirty = true;
                }
            }
        }
        if dirty {
            store.write_band_f(p_mask, y0, &mask, rows)?;
        }
    }
    Ok(())
}

fn uf_find(parent: &mut [i32], mut a: i32) -> i32 {
    while parent[a as usize] != a {
        let p = parent[a as usize];
        parent[a as usize] = parent[p as usize];
        a = parent[a as usize];
    }
    a
}

fn uf_union(parent: &mut [i32], a: i32, b: i32) {
    let (ra, rb) = (uf_find(parent, a), uf_find(parent, b));
    if ra != rb {
        // 小号根优先, 结果与扫描顺序无关地确定。
        if ra < rb { parent[rb as usize] = ra; } else { parent[ra as usize] = rb; }
    }
}

/// 紫色修复①: 连通暗剪影因子平面 (1=冻结参考帧, 非参考帧累积权重归零)。
///
/// 背景: 栅栏柱高出地平线约 450px, 带外上段被当作天空累积而发紫
/// (purple-fringe/REPORT.md)。本函数只沿「在雕刻带顶部已经是暗剪影」
/// 的列向上延伸: 逐列自下而上扫描, 像素亮度显著低于局部天空参照
/// (行x横向块的 p75, 块 256x64) 才继续雕刻; 连续 24 行不暗即停列。
/// 暗星云/银河暗带与地平线带不连通 (中间隔着亮辉光/正常天空),
/// 不会被追踪到; 即使连通, 亮度差 <14 (gamma8 标尺) 也不雕刻。
pub(super) fn build_silhouette_factor_s(
    store: &mut BandStore,
    p_base: i32,
    m: &Model,
    w: i32,
    h: i32,
) -> LRes<i32> {
    const BAND: i32 = 256;
    const CELL_W: i32 = 256;
    const CELL_H: i32 = 64;
    const DARK_DELTA: f32 = 14.0; // 低于局部天空参照多少算剪影 (gamma8 标尺)
    const GAP_MAX: i32 = 24; // 间隙预算基数 (实际阈值 GAP_MAX*2, 见扫描处计权)
    let gw = ((w + CELL_W - 1) / CELL_W).max(1);
    let gh = ((h + CELL_H - 1) / CELL_H).max(1);
    // 局部天空参照: 每格采样天空侧 (地平线以上 30px) 像素亮度 p90 (p75 在前景占格时被拉低, 柱1 漏检)。
    let mut cells: Vec<Vec<f32>> = vec![Vec::new(); (gw * gh) as usize];
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let band = posts::band_i(store, p_base, w, y0, rows)?;
        for ly in (0..rows).step_by(4) {
            let y = y0 + ly;
            let b = (ly * w) as usize;
            for x in (0..w).step_by(4) {
                if (y as f32) < m.horizon[x as usize] - 30.0 {
                    let c = ((y / CELL_H) * gw + x / CELL_W) as usize;
                    cells[c].push(lum_of(band[b + x as usize]));
                }
            }
        }
    }
    let mut sky_ref = vec![f32::NAN; (gw * gh) as usize];
    for (i, v) in cells.iter_mut().enumerate() {
        if v.len() >= 16 {
            v.sort_by(|a, b| a.total_cmp(b));
            // R38: 改用 p50 中位值替代 p90, 防止银河核心/亮星把局部天空参照拉高导致暗天光误判为地景“黑雾”。
            sky_ref[i] = v[v.len() / 2];
        }
    }
    // 空格 (地平线以下/采样不足) 用同列上方最近格填充, 再 3x3 平滑。
    // 梯度外推实验 (默认关, SF_MASK_TRIANGLE_FACTOR=1 开):
    // 实测参照格本身已随梯度下降, 再外推会把地面因子一并
    // 杀掉 (镇安 factor_px 771386 -> 707), 故默认保持常量填充。
    // v68.23: 行参照下限。高出地平线的大块前景 (树冠) 会填满
    // 256x64 参照格, 格中位本身就是树冠暗部, 剪影判定
    // lum < refr-drop 永不成立, 树冠因子恒 0 (Small Tree 实测
    // 冠区因子>0.5 占比 0.0%), 于是树冠被当天空进 MW 背景层
    // 压出黑晕。同行多数列仍是天空, 取同行有效格 p65 作参照
    // 下限: 树冠格参照抬回天空水平, 暗判定恢复; 银河暗带与
    // 地面不连通 (辉光带隔断), 连通域/逐列追踪仍不会漫入。
    let row_ref: Vec<f32> = if std::env::var("SF_NO_FG_ROWREF").map(|v| v == "1").unwrap_or(false) {
        vec![0.0; gh as usize]
    } else {
        (0..gh)
            .map(|cy| {
                let mut vals: Vec<f32> = (0..gw)
                    .map(|cx| sky_ref[(cy * gw + cx) as usize])
                    .filter(|v| v.is_finite())
                    .collect();
                if vals.len() < 4 {
                    0.0
                } else {
                    vals.sort_by(|a, b| a.total_cmp(b));
                    vals[(vals.len() as f32 * 0.65) as usize]
                }
            })
            .collect()
    };
    // 地平线以下行无采样格: 行参照向下延续最后一行天空参照,
    // 否则树干/地面在树列的参照被上方树冠格污染成暗值, 连通域
    // 在树干处断开、冠区因子仍为 0。
    let mut row_ref = row_ref;
    {
        let mut last = 0.0f32;
        for v in row_ref.iter_mut() {
            if *v > 0.0 {
                last = *v;
            } else {
                *v = last;
            }
        }
    }
    let grad_fill = m.boundary_fill && crate::skymask::triangle_fix_enabled()
        && std::env::var("SF_MASK_TRIANGLE_FACTOR").map(|v| v == "1").unwrap_or(false);
    for cx in 0..gw {
        let mut last = 64.0f32;
        let mut prev: Option<(i32, f32)> = None;
        let mut last_cy = -1i32;
        for cy in 0..gh {
            let i = (cy * gw + cx) as usize;
            if sky_ref[i].is_nan() {
                sky_ref[i] = if grad_fill && last_cy >= 0 {
                    match prev {
                        Some((pcy, pv)) if cy > pcy => {
                            let per_cell = (last - pv) / ((last_cy - pcy) as f32);
                            if per_cell < -2.0 {
                                (last + per_cell.max(-8.0) * ((cy - last_cy) as f32))
                                    .max(last - 25.0)
                            } else { last }
                        }
                        _ => last,
                    }
                } else { last };
            } else {
                if last_cy >= 0 {
                    prev = Some((last_cy, last));
                }
                last = sky_ref[i];
                last_cy = cy;
            }
        }
    }
    let raw_ref = sky_ref.clone();
    for cy in 0..gh {
        for cx in 0..gw {
            let mut acc = 0f32;
            let mut n = 0f32;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let xx = (cx + dx).clamp(0, gw - 1);
                    let yy = (cy + dy).clamp(0, gh - 1);
                    acc += raw_ref[(yy * gw + xx) as usize];
                    n += 1.0;
                }
            }
            sky_ref[(cy * gw + cx) as usize] = acc / n;
        }
    }
    for cy in 0..gh {
        let floor = row_ref[cy as usize] * 0.95;
        if floor > 0.0 {
            for cx in 0..gw {
                let i = (cy * gw + cx) as usize;
                if sky_ref[i] < floor {
                    sky_ref[i] = floor;
                }
            }
        }
    }
    let ref_at = |x: i32, y: i32| -> f32 {
        // 格中心双线性插值
        let fx = ((x as f32 + 0.5) / CELL_W as f32 - 0.5).clamp(0.0, (gw - 1) as f32);
        let fy = ((y as f32 + 0.5) / CELL_H as f32 - 0.5).clamp(0.0, (gh - 1) as f32);
        let x1 = fx.floor() as i32;
        let y1 = fy.floor() as i32;
        let x2 = (x1 + 1).min(gw - 1);
        let y2 = (y1 + 1).min(gh - 1);
        let wx = fx - x1 as f32;
        let wy = fy - y1 as f32;
        let v00 = sky_ref[(y1 * gw + x1) as usize];
        let v01 = sky_ref[(y1 * gw + x2) as usize];
        let v10 = sky_ref[(y2 * gw + x1) as usize];
        let v11 = sky_ref[(y2 * gw + x2) as usize];
        (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy
    };
    // 全高连通追踪: 自画面底部逐列向上。地面暗 -> 强暗连通; 天空列
    // 在地平线辉光带遇到亮行迅速断开; 栅栏柱/树干暗剪影穿过辉光带
    // 继续向上。模型地平线估计偏高 (实测 55% vs 真实 77%) 时以地平线
    // 为锚的初始化会落在天空里漏掉柱体, 故不依赖地平线锚点。
    let mut active: Vec<bool> = vec![true; w as usize];
    let mut gap = vec![0i32; w as usize];
    let p_factor = store.alloc_zeroed(F32)?;
    let mut carved_px: i64 = 0;
    let mut max_height: i32 = 0;
    // 强暗连通域 (与逐列追踪取并集): 柱体斜置时单列追踪会在柱
    // 上段与地面之间的亮带断列 (Small Tree 柱1: 柱身斜率约
    // 40px/400行, 列 x=770 上段 y2650-2800 与地面之间隔约 200 行
    // 亮天空, 间隙预算 96 必然断开; 紫像素因子覆盖仅 31.8%)。
    // 横向漂移追踪会让前锋绕过辉光带漫入天空 (模拟上空因子
    // >0.5 达 11.4%), 不可取。改走二维连通: 强暗 (低于参照 14+)
    // 像素 8 连通标号, 只保留触及画面底边的连通域 (地面/柱体/
    // 树干本体), 与逐列因子取并集。离线模拟: 柱1/柱2 紫像素
    // 覆盖 98.7%/98.1%, 上空/银河区因子 >0.5 占比 0.000%,
    // 全图因子 >0.5 仅 +0.33%。阈值放宽到低于参照 10 会漏进
    // 银河暗带 (8.4%), 故与强暗同阈 14。标号数设上限防极端
    // 噪声图内存膨胀, 超限放弃连通域并集 (逐列因子不受影响)。
    const CC_LABEL_CAP: usize = 16_000_000;
    let p_label = store.alloc_zeroed(U32)?;
    let mut parent: Vec<i32> = vec![0];
    let mut cc_overflow = false;
    let mut prev_labels = vec![0i32; w as usize];
    let mut bottom_labels: Vec<i32> = Vec::new();
    // 自下而上逐带扫描: 延伸区 (地平线以上 200px 起) 做连通追踪,
    // 雕刻带内 (地平线以上 200px 至以下 40px) 对剪影列直接判定。
    let mut y_end = h;
    while y_end > 0 {
        let y0 = (y_end - BAND).max(0);
        let rows = y_end - y0;
        let mut factor = vec![0f32; (rows * w) as usize];
        let mut labels = vec![0i32; (rows * w) as usize];
        let base = posts::band_i(store, p_base, w, y0, rows)?;
        let mut dirty = false;
        for ly in (0..rows).rev() {
            let y = y0 + ly;
            let b = (ly * w) as usize;
            for x in 0..w as usize {
                let hor0 = m.horizon[x] as i32;
                let lum = lum_of(base[b + x]);
                let refr = ref_at(x as i32, y);
                // 强暗连通域标号 (8 连通: 本行左邻 + 下一行三邻,
                // 自下而上扫描故下行即已标号行)。
                // R38: 自适应暗部阈值 (至少 DARK_DELTA, 且不低于参照亮度的 42% 落差),
                // 真实山脊仍远低于阈值, 而银河下方暗天光不会被误判为前景剪影。
                let dark_drop = DARK_DELTA.max(refr * 0.42);
                if !cc_overflow && lum < refr - dark_drop {
                    let mut lab = 0i32;
                    let neigh = [
                        if x > 0 { labels[b + x - 1] } else { 0 },
                        if x > 0 { prev_labels[x - 1] } else { 0 },
                        prev_labels[x],
                        if x + 1 < w as usize { prev_labels[x + 1] } else { 0 },
                    ];
                    for n in neigh {
                        if n > 0 {
                            if lab == 0 { lab = n; } else { uf_union(&mut parent, lab, n); }
                        }
                    }
                    if lab == 0 {
                        if parent.len() >= CC_LABEL_CAP {
                            cc_overflow = true;
                        } else {
                            lab = parent.len() as i32;
                            parent.push(lab);
                        }
                    }
                    labels[b + x] = lab;
                }
                // 注: 不做地平线羽化带全列因子 — 模型地平线估高时会在
                // 天空里压出波浪暗带 (实测); 紫带由连通追踪的地面因子
                // 本身覆盖。
                if !active[x] {
                    continue;
                }
                let hor = hor0;
                // 强暗 (低于参照 14+) 重置间隙; 弱暗 (10-14) 间隙+1;
                // 亮行间隙+2; 间隙>96 断列 (约 48 亮行: 容忍横杆等
                // 水平亮结构横穿柱列与树枝间隙; 辉光带天空列亮行
                // 远多于此, 仍在此断开)。
                let weak_drop = 10.0f32.max(refr * 0.30);
                if lum < refr - dark_drop {
                    gap[x] = 0;
                } else if lum < refr - weak_drop {
                    gap[x] += 1;
                    if gap[x] > GAP_MAX {
                        active[x] = false;
                        continue;
                    }
                } else {
                    gap[x] += 2;
                    if gap[x] > GAP_MAX {
                        active[x] = false;
                        continue;
                    }
                }
                let thr = refr - dark_drop;
                let f = ((lum - (thr - 6.0)) / 12.0).clamp(0.0, 1.0);
                let keep = f * f * (3.0 - 2.0 * f);
                if keep < 1.0 {
                    factor[b + x] = factor[b + x].max(1.0 - keep);
                    dirty = true;
                    if keep <= 0.5 {
                        carved_px += 1;
                        let height = hor - y;
                        if height > max_height {
                            max_height = height;
                        }
                    }
                }
            }
            prev_labels.copy_from_slice(&labels[b..b + w as usize]);
            if y == h - 1 {
                bottom_labels = prev_labels.clone();
            }
        }
        if dirty {
            store.write_band_f(p_factor, y0, &factor, rows)?;
        }
        if !cc_overflow {
            store.write_band_i(p_label, y0, &labels, rows)?;
        }
        y_end = y0;
    }
    // 连通域并集: 触底连通域的强暗像素补因子 (与逐列因子取 max)。
    let mut cc_added_px: i64 = 0;
    if !cc_overflow && parent.len() > 1 {
        let mut kept_root = vec![false; parent.len()];
        for &lab in &bottom_labels {
            if lab > 0 {
                let r = uf_find(&mut parent, lab);
                kept_root[r as usize] = true;
            }
        }
        let mut kept_label = vec![false; parent.len()];
        for lab in 1..parent.len() {
            let r = uf_find(&mut parent, lab as i32);
            kept_label[lab] = kept_root[r as usize];
        }
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let labels = posts::band_i(store, p_label, w, y0, rows)?;
            if !labels.iter().any(|&lab| lab > 0 && kept_label[lab as usize]) {
                continue;
            }
            let base = posts::band_i(store, p_base, w, y0, rows)?;
            let mut factor = posts::band_f(store, p_factor, w, y0, rows)?;
            let mut dirty = false;
            for ly in 0..rows {
                let y = y0 + ly;
                let b = (ly * w) as usize;
                for x in 0..w as usize {
                    let lab = labels[b + x];
                    if lab <= 0 || !kept_label[lab as usize] {
                        continue;
                    }
                    let lum = lum_of(base[b + x]);
                    let refr = ref_at(x as i32, y);
                    let thr = refr - DARK_DELTA.max(refr * 0.42);
                    let f = ((lum - (thr - 6.0)) / 12.0).clamp(0.0, 1.0);
                    let v = 1.0 - f * f * (3.0 - 2.0 * f);
                    if v > factor[b + x] {
                        if factor[b + x] <= 0.5 && v > 0.5 {
                            cc_added_px += 1;
                        }
                        factor[b + x] = v;
                        dirty = true;
                    }
                }
            }
            if dirty {
                store.write_band_f(p_factor, y0, &factor, rows)?;
            }
        }
    }
    store.free_plane(p_label);
    // R41: 对最终剪影因子做紧半径高斯平滑 (r=9, sigma=2.8), 消除逐列追踪产生的垂直阶梯/尖刺接缝。
    let p_ftmp = store.alloc_zeroed(F32)?;
    gauss31_banded(store, p_factor, p_ftmp, w, h)?;
    store.free_plane(p_ftmp);
    if std::env::var_os("SF_PURPLE_DEBUG").is_some() {
        eprintln!(
            "[purple-carve] factor_px={} cc_added_px={} cc_labels={} cc_overflow={} max_height_above_horizon={}",
            carved_px + cc_added_px, cc_added_px, parent.len() - 1, cc_overflow, max_height
        );
    }
    if let Some(path) = std::env::var_os("SF_PURPLE_DUMP_FACTOR") {
        use std::io::Write;
        let mut f = std::fs::File::create(path).map_err(|e| e.to_string())?;
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let band = posts::band_f(store, p_factor, w, y0, rows)?;
            let bytes = unsafe {
                std::slice::from_raw_parts(band.as_ptr() as *const u8, band.len() * 4)
            };
            f.write_all(bytes).map_err(|e| e.to_string())?;
        }
    }
    // 诊断转储 (env 门控, 默认关): 参考帧 gamma 底图 + 天空参照格 + 地平线,
    // 供离线复现逐列追踪、定位剪影漏检段。
    if let Some(path) = std::env::var_os("SF_PURPLE_DUMP_BASE") {
        use std::io::Write;
        let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let band = posts::band_i(store, p_base, w, y0, rows)?;
            let bytes = unsafe {
                std::slice::from_raw_parts(band.as_ptr() as *const u8, band.len() * 4)
            };
            f.write_all(bytes).map_err(|e| e.to_string())?;
        }
        let mut meta = format!("w={} h={} gw={} gh={} cell_w={} cell_h={}\nsky_ref=", w, h, gw, gh, CELL_W, CELL_H);
        for (i, v) in sky_ref.iter().enumerate() {
            if i > 0 { meta.push(','); }
            meta.push_str(&format!("{:.3}", v));
        }
        meta.push_str("\nhorizon=");
        for (i, v) in m.horizon.iter().enumerate() {
            if i > 0 { meta.push(','); }
            meta.push_str(&format!("{:.2}", v));
        }
        meta.push('\n');
        std::fs::write(format!("{}.meta", path.to_string_lossy()), meta).map_err(|e| e.to_string())?;
    }
    Ok(p_factor)
}

pub(super) fn snapshot16_s(store: &mut BandStore, p_img: [i32; 3], w: i32, h: i32) -> LRes<[i32; 3]> {
    let mut out = [0i32; 3];
    const BAND: i32 = 256;
    let dbg = std::env::var("SF_DEBUG").is_ok();
    for c in 0..3 {
        out[c] = store.alloc(crate::store::U16)?;
        let mut fmax = 0f32;
        let mut argmax = (0i32, 0i32);
        let mut buckets = [0i64; 6]; // (4,6] (6,8] (8,12] (12,16] (16,24] >24
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let band = posts::band_f(store, p_img[c], w, y0, rows)?;
            let mut q = vec![0u16; band.len()];
            for j in 0..band.len() {
                if dbg {
                    let v = band[j];
                    if v > fmax {
                        fmax = v;
                        argmax = ((j as i32) % w, y0 + (j as i32) / w);
                    }
                    if v > 4.0 {
                        let b = if v <= 6.0 {
                            0
                        } else if v <= 8.0 {
                            1
                        } else if v <= 12.0 {
                            2
                        } else if v <= 16.0 {
                            3
                        } else if v <= 24.0 {
                            4
                        } else {
                            5
                        };
                        buckets[b] += 1;
                    }
                }
                q[j] = quantize16(band[j]);
            }
            store.write_band_h(out[c], y0, &q, rows)?;
        }
        if dbg {
            eprintln!(
                "[snap16] ch{} float_max={:.3} at ({},{}) buckets(4-6,6-8,8-12,12-16,16-24,>24)={:?}",
                c, fmax, argmax.0, argmax.1, buckets
            );
        }
    }
    Ok(out)
}

/// 32 位浮点线性快照 (FITS32 导出用): p_img 三平面原样复制, 无
/// lin16 的 1/4096 量化步长与 16.0 钳顶。仅 export_fits32 时调用,
/// 默认路径数值/内存零影响。
pub(super) fn snapshot32_s(store: &mut BandStore, p_img: [i32; 3], w: i32, h: i32) -> LRes<[i32; 3]> {
    let mut out = [0i32; 3];
    const BAND: i32 = 256;
    for c in 0..3 {
        out[c] = store.alloc(crate::store::F32)?;
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let band = posts::band_f(store, p_img[c], w, y0, rows)?;
            store.write_band_f(out[c], y0, &band, rows)?;
        }
    }
    Ok(out)
}

/// PngWriter16.quantize16: clamp(round(v * 4096), 0, 65535)。
/// v3.1.3 起标度由 16384 改为 4096 (量化顶 4.0 -> 16.0): 实测 25 帧产物浮点
/// 峰值达 ~32, 旧标度下 2465 px 被钳在顶, 深饱和星核的重建结果 (浮点域)
/// 在导出里完全不可见 (v3.1.2/v3.1.3 导出孔径色比逐值相同); 新标度下仅
/// ~31 px 仍触顶。_view 调性映射走浮点平面, 不受此标度影响 (逐字节等价)。
/// 代价: 同一浮点值的导出数值为旧版的 1/4 (跨版本比对 PNG16 须注意标度)。
pub fn quantize16(v: f32) -> u16 {
    let q = (v as f64 * 4096.0).round() as i64;
    if q < 0 {
        0
    } else if q > 65535 {
        65535
    } else {
        q as u16
    }
}

/// R50 (Part A): 多帧物理运动一致性精修天空蒙版。
/// 原理: 固定不动 (原图坐标残差小) = 地景; 跟随星空转动 (tf.map 对齐残差小) = 天空。
/// 仅在存在真实运动证据的区域覆盖 p_mask，无纹理平场区域平滑回退至先验蒙版 (R50 Part B 山脊线)。
/// v68.28 (SF_MASK_V2 默认开): ds=2 面积平均 (旧 ds=4 点采样, 细枝混叠/漏采)
/// + logit 非对称融合治纯天空 mk≈0.93 软塌 (motion_sky_probability_v2)
/// + 置信重新标定 + 边缘感知平滑 (旧 3x3 均值抹平枝缘) + 返回证据网格
/// 供 semantic 全域约束反证否决。SF_MASK_V2=0 逐式回旧口径 (证据 None)。
pub(super) fn refine_mask_with_motion_s(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    p_mask: i32,
    plans: &[LPlan],
    noise_sig: f32,
    w: i32,
    h: i32,
) -> LRes<(usize, Option<crate::skymask::MotionEvidence>)> {
    if std::env::var("SF_MOTION_MASK").map(|v| v == "0").unwrap_or(false) {
        return Ok((0, None));
    }
    if w < 32 || h < 32 {
        return Ok((0, None));
    }
    let v2 = crate::skymask::mask_v2_enabled();
    let candidates: Vec<&LPlan> = plans
        .iter()
        .filter(|p| p.index != 0 && p.tf.is_some())
        .collect();
    if candidates.is_empty() {
        return Ok((0, None));
    }
    // 均匀抽取最多 4 帧（优先包含最早与最晚帧，最大化地球自转位移）
    let mut picked: Vec<&LPlan> = Vec::with_capacity(4);
    if candidates.len() <= 4 {
        picked.extend(candidates.iter().copied());
    } else {
        let last = candidates.len() - 1;
        for i in 0..4usize {
            let idx = (i * last) / 3;
            picked.push(candidates[idx]);
        }
    }

    let ds: i32 = if v2 {
        std::env::var("SF_MOTION_DS").ok().and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(2).clamp(1, 4)
    } else {
        4
    };
    let gw = (w + ds - 1) / ds;
    let gh = (h + ds - 1) / ds;
    let gn = (gw as usize) * (gh as usize);

    let read_lum_ds = |source: &mut dyn LinearSource, frame_idx: i32, gain: f32| -> LRes<Vec<f32>> {
        let mut grid = vec![0f32; gn];
        source.begin_frame(frame_idx)?;
        let res = (|| -> LRes<()> {
            for y0 in (0..h).step_by(BAND_READ as usize) {
                let y1 = (y0 + BAND_READ).min(h);
                let rows = y1 - y0;
                let bn = (rows * w) as usize;
                let mut b_r = vec![0f32; bn];
                let mut b_g = vec![0f32; bn];
                let mut b_b = vec![0f32; bn];
                source.read_band(y0, y1, &mut b_r, &mut b_g, &mut b_b)?;
                if v2 {
                    // v68.28: ds x ds 面积平均 (先累加, 带读完后除以格内像素数)
                    for ly in 0..rows {
                        let y = y0 + ly;
                        let gy = (y / ds) as usize;
                        if gy >= gh as usize {
                            continue;
                        }
                        let row = (ly * w) as usize;
                        let gbase = gy * gw as usize;
                        for x in 0..w {
                            let gx = (x / ds) as usize;
                            if gx >= gw as usize {
                                continue;
                            }
                            let j = row + x as usize;
                            let lum = (0.299 * b_r[j] + 0.587 * b_g[j] + 0.114 * b_b[j]) * gain;
                            if lum.is_finite() {
                                grid[gbase + gx] += lum.max(0.0);
                            }
                        }
                    }
                } else {
                    for ly in 0..rows {
                        let y = y0 + ly;
                        if y % ds != 0 {
                            continue;
                        }
                        let gy = (y / ds) as usize;
                        if gy >= gh as usize {
                            continue;
                        }
                        let row = (ly * w) as usize;
                        let gbase = gy * gw as usize;
                        for gx in 0..gw {
                            let x = (gx * ds).min(w - 1) as usize;
                            let j = row + x;
                            let lum = (0.299 * b_r[j] + 0.587 * b_g[j] + 0.114 * b_b[j]) * gain;
                            grid[gbase + gx as usize] = if lum.is_finite() { lum.max(0.0) } else { 0.0 };
                        }
                    }
                }
            }
            Ok(())
        })();
        source.end_frame();
        res?;
        if v2 {
            for gy in 0..gh {
                let cy = ds.min(h - gy * ds).max(1) as f32;
                for gx in 0..gw {
                    let cx = ds.min(w - gx * ds).max(1) as f32;
                    grid[(gy * gw + gx) as usize] /= cx * cy;
                }
            }
        }
        Ok(grid)
    };

    let ref_grid = read_lum_ds(src, 0, 1.0)?;
    let mut frames_lum: Vec<(Vec<f32>, &Transform)> = Vec::with_capacity(picked.len());
    for plan in &picked {
        if let Some(tf) = plan.tf.as_ref() {
            let gain = if plan.gain.is_finite() && plan.gain > 0.0 { plan.gain } else { 1.0 };
            let grid = read_lum_ds(src, plan.index, gain)?;
            frames_lum.push((grid, tf));
        }
    }
    if frames_lum.is_empty() {
        return Ok((0, None));
    }

    // 采样先验蒙版 (来自 R50 Part B 像素山脊线)
    let mut prior_grid = vec![0.5f32; gn];
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mb = posts::band_f(store, p_mask, w, y0, rows)?;
        if v2 {
            for ly in 0..rows {
                let y = y0 + ly;
                let gy = (y / ds) as usize;
                if gy >= gh as usize {
                    continue;
                }
                let row = (ly * w) as usize;
                let gbase = gy * gw as usize;
                for x in 0..w {
                    let gx = (x / ds) as usize;
                    if gx < gw as usize {
                        prior_grid[gbase + gx] += mb[row + x as usize];
                    }
                }
            }
        } else {
            for ly in 0..rows {
                let y = y0 + ly;
                if y % ds != 0 {
                    continue;
                }
                let gy = (y / ds) as usize;
                if gy >= gh as usize {
                    continue;
                }
                let row = (ly * w) as usize;
                let gbase = gy * gw as usize;
                for gx in 0..gw {
                    let x = (gx * ds).min(w - 1) as usize;
                    prior_grid[gbase + gx as usize] = mb[row + x];
                }
            }
        }
    }
    if v2 {
        // prior_grid 初值 0.5 是旧点采样未覆盖格的回退; 面积平均须先清零再除
        // —— 上面累加时初值已混入, 这里按 (sum-0.5)/cnt 还原 (每格恰加一次初值)。
        for gy in 0..gh {
            let cy = ds.min(h - gy * ds).max(1) as f32;
            for gx in 0..gw {
                let cx = ds.min(w - gx * ds).max(1) as f32;
                let idx = (gy * gw + gx) as usize;
                prior_grid[idx] = ((prior_grid[idx] - 0.5) / (cx * cy)).clamp(0.0, 1.0);
            }
        }
    }

    let sample_bilinear = |grid: &[f32], sx: f64, sy: f64| -> Option<f32> {
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        let fx = sx / ds as f64;
        let fy = sy / ds as f64;
        if fx < 0.0 || fy < 0.0 || fx > (gw - 1) as f64 || fy > (gh - 1) as f64 {
            return None;
        }
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let x1 = (x0 + 1).min(gw - 1);
        let y1 = (y0 + 1).min(gh - 1);
        let wx = (fx - x0 as f64) as f32;
        let wy = (fy - y0 as f64) as f32;
        let v00 = grid[(y0 * gw + x0) as usize];
        let v01 = grid[(y0 * gw + x1) as usize];
        let v10 = grid[(y1 * gw + x0) as usize];
        let v11 = grid[(y1 * gw + x1) as usize];
        Some((v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy)
    };

    // 估计噪声底噪 (结合管线噪声估计与帧间最小残差 MAD)
    let mut noise_samples = Vec::with_capacity(1024);
    let step_g = (gn / 1024).max(1);
    let mut gi_s = 0usize;
    while gi_s < gn {
        let rv = ref_grid[gi_s];
        let fv = frames_lum[0].0[gi_s];
        noise_samples.push((fv - rv).abs());
        gi_s += step_g;
    }
    let mad = robust_mad_sigma(&noise_samples);
    let base_ns_raw = if noise_sig.is_finite() && noise_sig > 0.0 { noise_sig } else { 0.002 };
    // v68.28: 面积平均后格噪声低于逐像素 noise_sig (去马赛克相关, 按
    // 1.6/(ds+1) 折算, ds=2 时 x0.53); mad 本身已在格上测, 自动跟随。
    let base_ns = if v2 { base_ns_raw * 1.6 / (ds as f32 + 1.0) } else { base_ns_raw };
    let noise_floor = (base_ns.max(mad * 1.5)).max(0.0015);
    let eps = (noise_floor * 0.25).max(1e-5);

    let mut out_grid = vec![0f32; gn];
    let mut ev_score = if v2 { vec![0f32; gn] } else { Vec::new() };
    let mut ev_conf = if v2 { vec![0f32; gn] } else { Vec::new() };
    let motion_gain: f32 = if v2 {
        std::env::var("SF_MOTION_GAIN").ok().and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0).unwrap_or(9.0)
    } else {
        5.5
    };
    let mut stat_diffs = [0f32; 4];
    let mut sky_diffs = [0f32; 4];
    for gy in 0..gh {
        let ry = (gy * ds).min(h - 1) as f64;
        let gbase = (gy * gw) as usize;
        for gx in 0..gw {
            let rx = (gx * ds).min(w - 1) as f64;
            let idx = gbase + gx as usize;
            let rv = ref_grid[idx];
            let prior = prior_grid[idx];
            let mut ns = 0usize;
            let mut nk = 0usize;
            for (fg, tf) in &frames_lum {
                stat_diffs[ns] = (fg[idx] - rv).abs();
                ns += 1;
                let mapped = tf.map(rx, ry);
                if let Some(sv) = sample_bilinear(fg, mapped.0, mapped.1) {
                    sky_diffs[nk] = (sv - rv).abs();
                    nk += 1;
                }
            }
            if ns == 0 || nk == 0 {
                out_grid[idx] = prior;
                continue;
            }
            stat_diffs[..ns].sort_by(|a, b| a.total_cmp(b));
            sky_diffs[..nk].sort_by(|a, b| a.total_cmp(b));
            let v_static = stat_diffs[ns / 2];
            let v_sky = sky_diffs[nk / 2];
            if v2 {
                out_grid[idx] = motion_sky_probability_v2(
                    v_static, v_sky, prior, noise_floor, eps, motion_gain,
                );
                ev_score[idx] = motion_consistency_score(v_static, v_sky, eps);
                ev_conf[idx] = motion_confidence_v2(v_static, v_sky, noise_floor);
            } else {
                out_grid[idx] = motion_sky_probability(v_static, v_sky, prior, noise_floor, eps, 5.5);
            }
        }
    }

    // 轻量 3×3 空间平滑去除单点噪点
    // v68.28: v2 边缘感知 (按参考帧格亮度差加权, 中心权重 2): 枝缘两侧
    // 亮度差大时不跨边平均, 旧 3x3 均值在 ds=4 下把 <8px 细枝抹平。
    let mut smooth_grid = vec![0f32; gn];
    for gy in 0..gh {
        for gx in 0..gw {
            let cidx = (gy * gw + gx) as usize;
            let mut acc = 0f32;
            let mut cnt = 0f32;
            for dy in -1..=1i32 {
                let yy = (gy + dy).clamp(0, gh - 1);
                for dx in -1..=1i32 {
                    let xx = (gx + dx).clamp(0, gw - 1);
                    let nidx = (yy * gw + xx) as usize;
                    let wgt = if v2 {
                        if dx == 0 && dy == 0 {
                            2.0
                        } else {
                            let dl = (ref_grid[nidx] - ref_grid[cidx]).abs();
                            let sc = 3.0 * noise_floor + 0.0015;
                            1.0 / (1.0 + (dl / sc) * (dl / sc))
                        }
                    } else {
                        1.0
                    };
                    acc += wgt * out_grid[nidx];
                    cnt += wgt;
                }
            }
            smooth_grid[cidx] = acc / cnt;
        }
    }
    if std::env::var("SF_MOTION_STATS").map(|v| v == "1").unwrap_or(false) {
        let pct = |g: &[f32], q: f32| -> f32 {
            if g.is_empty() { return 0.0; }
            let step = (g.len() / 8192).max(1);
            let mut v: Vec<f32> = g.iter().step_by(step).copied().collect();
            v.sort_by(|a, b| a.total_cmp(b));
            v[((v.len() as f32 * q) as usize).min(v.len() - 1)]
        };
        eprintln!(
            "[motion] v2={} ds={} gain={:.1} noise_floor={:.5} mad={:.5} out p10/p50/p90={:.3}/{:.3}/{:.3} score p10/p50/p90={:.3}/{:.3}/{:.3} conf p50/p90={:.3}/{:.3}",
            v2, ds, motion_gain, noise_floor, mad,
            pct(&smooth_grid, 0.1), pct(&smooth_grid, 0.5), pct(&smooth_grid, 0.9),
            pct(&ev_score, 0.1), pct(&ev_score, 0.5), pct(&ev_score, 0.9),
            pct(&ev_conf, 0.5), pct(&ev_conf, 0.9),
        );
    }

    // 双线性上采样回写 p_mask
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut band = vec![0f32; (rows * w) as usize];
        for ly in 0..rows {
            let y = y0 + ly;
            let fy = (y as f32) / (ds as f32);
            let gy0 = (fy.floor() as i32).clamp(0, gh - 1);
            let gy1 = (gy0 + 1).min(gh - 1);
            let wy = (fy - gy0 as f32).clamp(0.0, 1.0);
            let rbase = (ly * w) as usize;
            for x in 0..w {
                let fx = (x as f32) / (ds as f32);
                let gx0 = (fx.floor() as i32).clamp(0, gw - 1);
                let gx1 = (gx0 + 1).min(gw - 1);
                let wx = (fx - gx0 as f32).clamp(0.0, 1.0);
                let v00 = smooth_grid[(gy0 * gw + gx0) as usize];
                let v01 = smooth_grid[(gy0 * gw + gx1) as usize];
                let v10 = smooth_grid[(gy1 * gw + gx0) as usize];
                let v11 = smooth_grid[(gy1 * gw + gx1) as usize];
                band[rbase + x as usize] = (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy)
                    + (v10 * (1.0 - wx) + v11 * wx) * wy;
            }
        }
        store.write_band_f(p_mask, y0, &band, rows)?;
    }
    let evidence = if v2 {
        Some(crate::skymask::MotionEvidence { ds, gw, gh, score: ev_score, conf: ev_conf })
    } else {
        None
    };
    Ok((frames_lum.len(), evidence))
}

/// v68.28: semantic 全域置信约束融合 (带式版, 堆栈通路)。
/// 与 skymask::fuse_semantic_prior_v2 同一 semantic_clamp_pixel 口径;
/// 带式读写避免整图 mask+base 双平面 (24MP 时约 192MB)。幂等, guided
/// 后再调一次即 re-clamp。返回 guide 天空亮度中位 (摘要/诊断用)。
pub(super) fn fuse_semantic_banded_s(
    store: &mut BandStore,
    p_mask: i32,
    p_base: i32,
    sem: &[f32],
    sw: i32,
    sh: i32,
    weight: f32,
    evidence: Option<&crate::skymask::MotionEvidence>,
    w: i32,
    h: i32,
) -> LRes<Option<f32>> {
    use crate::skymask::{semantic_clamp_pixel, semantic_sample, semantic_strength};
    let strength = semantic_strength(weight);
    if strength <= 0.0 || sw <= 0 || sh <= 0
        || sem.len() != (sw as usize) * (sh as usize)
    {
        return Ok(None);
    }
    // guide 天空亮度中位: 与 skymask::semantic_guide_sky_med 同采样口径,
    // 带式逐采样行读 base (不整图载入)。
    let sky_med = {
        let step = (((w as i64 * h as i64) / 16384).max(1) as f64).sqrt().ceil() as i32;
        let mut vals: Vec<f32> = Vec::with_capacity(4096);
        let mut y = step / 2;
        while y < h {
            let row = posts::band_i(store, p_base, w, y, 1)?;
            let mut x = step / 2;
            while x < w {
                if semantic_sample(sem, sw, sh, w, h, x, y) > 0.9 {
                    vals.push(lum_of(row[x as usize]));
                }
                x += step;
            }
            y += step;
        }
        if vals.len() < 64 {
            None
        } else {
            vals.sort_by(|a, b| a.total_cmp(b));
            let med = vals[vals.len() / 2];
            if med > 4.0 { Some(med) } else { None }
        }
    };
    // 列上采样参数预计算 (与 semantic_sample 逐式一致)
    let mut cols: Vec<(usize, usize, f32)> = Vec::with_capacity(w as usize);
    for x in 0..w {
        let fx = if w > 1 { (x as f32) * ((sw - 1) as f32) / ((w - 1) as f32) } else { 0.0 };
        let x0 = (fx.floor() as i32).clamp(0, sw - 1);
        let x1 = (x0 + 1).min(sw - 1);
        cols.push((x0 as usize, x1 as usize, (fx - x0 as f32).clamp(0.0, 1.0)));
    }
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut mb = posts::band_f(store, p_mask, w, y0, rows)?;
        let bb = posts::band_i(store, p_base, w, y0, rows)?;
        for ly in 0..rows {
            let y = y0 + ly;
            let fy = if h > 1 { (y as f32) * ((sh - 1) as f32) / ((h - 1) as f32) } else { 0.0 };
            let sy0 = (fy.floor() as i32).clamp(0, sh - 1);
            let sy1 = (sy0 + 1).min(sh - 1);
            let wy = (fy - sy0 as f32).clamp(0.0, 1.0);
            let r0 = (sy0 * sw) as usize;
            let r1 = (sy1 * sw) as usize;
            let base = (ly * w) as usize;
            for x in 0..w {
                let (cx0, cx1, wx) = cols[x as usize];
                let sv = (sem[r0 + cx0] * (1.0 - wx) + sem[r0 + cx1] * wx) * (1.0 - wy)
                    + (sem[r1 + cx0] * (1.0 - wx) + sem[r1 + cx1] * wx) * wy;
                // 中间概率区无约束, 跳过亮度/证据采样 (大多数边界外像素仍
                // 是极端值, 这里只省中间带)
                if sv > 0.30 && sv < 0.70 {
                    continue;
                }
                let j = base + x as usize;
                let mo = evidence.map(|e| e.sample(x, y));
                mb[j] = semantic_clamp_pixel(
                    mb[j], sv, strength, Some(lum_of(bb[j])), sky_med, mo,
                );
            }
        }
        store.write_band_f(p_mask, y0, &mb, rows)?;
    }
    Ok(sky_med)
}

/// v68.28: guided filter 带式版 (堆栈通路融合最后一步)。
/// 与 skymask::guided_filter_mask 同公式 (guide=参考帧 gamma8 亮度/255),
/// 条带+2r halo 计算, 内存与画高无关 (整图版 24MP 约 11 个 f32 平面)。
/// SF_GUIDED_FILTER=0 时跳过 (审计分离臂口径保留)。
pub(super) fn guided_filter_banded_s(
    store: &mut BandStore,
    p_mask: i32,
    p_base: i32,
    w: i32,
    h: i32,
    radius: i32,
    eps: f32,
) -> LRes<()> {
    if !crate::skymask::guided_filter_enabled() || w <= 0 || h <= 0 || radius <= 0 {
        return Ok(());
    }
    let r = radius.clamp(1, 16) as usize;
    let halo = (2 * r) as i32;
    const STRIP: i32 = 384;
    let wu = w as usize;
    for y0 in (0..h).step_by(STRIP as usize) {
        let y1 = (y0 + STRIP).min(h);
        let sy0 = (y0 - halo).max(0);
        let sy1 = (y1 + halo).min(h);
        let srows = (sy1 - sy0) as usize;
        let mb = posts::band_f(store, p_mask, w, sy0, sy1 - sy0)?;
        let bb = posts::band_i(store, p_base, w, sy0, sy1 - sy0)?;
        let n = srows * wu;
        let mut g = vec![0f32; n];
        let mut gg = vec![0f32; n];
        let mut gm = vec![0f32; n];
        let mut m = vec![0f32; n];
        for i in 0..n {
            let gv = (lum_of(bb[i]) / 255.0).clamp(0.0, 1.0);
            let mv = if mb[i].is_finite() { mb[i].clamp(0.0, 1.0) } else { 0.0 };
            g[i] = gv;
            gg[i] = gv * gv;
            gm[i] = gv * mv;
            m[i] = mv;
        }
        drop(bb);
        drop(mb);
        let mean_g = crate::skymask::box_mean_2d(&g, wu, srows, r);
        let mean_m = crate::skymask::box_mean_2d(&m, wu, srows, r);
        let mean_gg = crate::skymask::box_mean_2d(&gg, wu, srows, r);
        let mean_gm = crate::skymask::box_mean_2d(&gm, wu, srows, r);
        drop(gg);
        drop(gm);
        drop(m);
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
        drop(mean_g);
        drop(mean_m);
        drop(mean_gg);
        drop(mean_gm);
        let mean_a = crate::skymask::box_mean_2d(&a, wu, srows, r);
        let mean_b = crate::skymask::box_mean_2d(&b, wu, srows, r);
        drop(a);
        drop(b);
        let rows = y1 - y0;
        let off = ((y0 - sy0) as usize) * wu;
        let mut out = vec![0f32; (rows as usize) * wu];
        for i in 0..out.len() {
            let j = off + i;
            out[i] = (mean_a[j] * g[j] + mean_b[j]).clamp(0.0, 1.0);
        }
        store.write_band_f(p_mask, y0, &out, rows)?;
    }
    Ok(())
}

/// 诊断: 把蒙版平面原样 dump 成 f32 LE 文件 (SF_DUMP_MASK_PLANE/STAGE)。
pub(super) fn dump_mask_plane_s(store: &mut BandStore, p_mask: i32, w: i32, h: i32, path: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::File::create(path) {
        for y0 in (0..h).step_by(256) {
            let rows = 256.min(h - y0);
            if let Ok(band) = posts::band_f(store, p_mask, w, y0, rows) {
                let bytes = unsafe {
                    std::slice::from_raw_parts(band.as_ptr() as *const u8, band.len() * 4)
                };
                let _ = f.write_all(bytes);
            }
        }
    }
}
