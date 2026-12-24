//! 星点检测 — Java 版 StarDetector 的逐式移植
//! (原算法来自 OpenSkyStacker, MIT; 多档鲁棒 σ 灵敏度阶梯)。

#[derive(Debug, Clone, Copy, Default)]
pub struct Star {
    pub x: f32,
    pub y: f32,
    pub value: f32,
    pub peak: f32,
    pub area: i32,
}

#[derive(Debug, Clone)]
pub struct DetectionResult {
    pub stars: Vec<Star>,
    pub level: i32,
    pub sigma: f32,
    pub sigma_plain: f32,
    pub sigma_robust: f32,
    pub threshold: f32,
    pub min_peak: f32,
}

pub const DEFAULT_THRESHOLD_COEFF: f32 = 20.0;

const TARGET_STARS: usize = 100;
const MAX_SANE_STARS: usize = 20000;
const MAX_AREA: i32 = 1000;

const LADDER: [[f32; 3]; 5] = [
    [20.0, 28.0, 2.0],
    [10.0, 14.0, 2.0],
    [6.0, 9.0, 2.0],
    [4.0, 6.0, 2.0],
    [3.0, 4.5, 3.0],
];

pub fn get_stars(gray: &[f32], w: i32, h: i32, threshold_coeff: f32) -> Vec<Star> {
    detect(gray, w, h, threshold_coeff).stars
}

pub fn detect(gray: &[f32], w: i32, h: i32, threshold_coeff: f32) -> DetectionResult {
    detect_masked(gray, w, h, threshold_coeff, None)
}

/// Validity-aware star detection. Invalid pixels are excluded from background/noise
/// statistics and cannot join or seed a flood-filled star component.
pub fn detect_masked(gray: &[f32], w: i32, h: i32, threshold_coeff: f32, valid: Option<&[u8]>) -> DetectionResult {
    // Validate dimensions before any signed multiplication or image-sized allocation.
    // The flood-fill implementation uses i32 pixel indices, so keep the pixel count
    // within that representable range as well as matching the supplied buffer.
    let Some(pixel_count) = checked_pixel_count(w, h) else {
        return empty_detection();
    };
    if pixel_count != gray.len() {
        return empty_detection();
    }
    if valid.map_or(false, |m| m.len() != pixel_count) {
        return empty_detection();
    }
    let valid_count = valid.map_or(pixel_count, |m| m.iter().filter(|&&v| v != 0).count());
    if valid_count < 64 { return empty_detection(); }
    // Background interpolation requires a dense image. Fill invalid locations with
    // the median of valid samples, then strictly exclude them from all statistics
    // and connected components below. This avoids treating holes as dark stars.
    let mut sanitized;
    let input = if let Some(mask) = valid {
        let mut samples: Vec<f32> = gray.iter().zip(mask).filter_map(|(&v,&ok)| if ok != 0 && v.is_finite() { Some(v) } else { None }).collect();
        if samples.is_empty() { return empty_detection(); }
        samples.sort_by(|a,b| a.total_cmp(b));
        let fill = samples[samples.len()/2];
        sanitized = gray.iter().zip(mask).map(|(&v,&ok)| if ok != 0 && v.is_finite() { v } else { fill }).collect::<Vec<_>>();
        sanitized.as_slice()
    } else { gray };
    let sky = generate_sky_background(input, w, h);
    if sky.len() != pixel_count {
        return empty_detection();
    }
    let mut residual = vec![0f32; pixel_count];
    for i in 0..residual.len() {
        residual[i] = input[i] - sky[i];
    }
    drop(sky);
    let st = compute_stats_masked(&residual, w, h, valid);

    // 首轮与阶梯同口径用鲁棒 σ: 非鲁棒 std 被亮星/星云/地景拉高,
    // 首轮阈值虚高常整档失灵 (或只剩最亮几颗被误判 acceptable)。
    let r0 = run_level(
        &residual,
        w,
        h,
        (st.sigma_robust * (threshold_coeff as f64) * 1.5) as f32,
        (st.sigma_robust * (threshold_coeff as f64) * 2.0) as f32,
        1,
        0,
        st.sigma_robust as f32,
        &st,
        valid,
    );
    if is_acceptable(&r0) {
        return r0;
    }
    let mut best = r0;
    for li in 0..LADDER.len() {
        let thr = (st.sigma_robust * (LADDER[li][0] as f64)) as f32;
        let peak = (st.sigma_robust * (LADDER[li][1] as f64)) as f32;
        let min_area = LADDER[li][2] as i32;
        let r = run_level(&residual, w, h, thr, peak, min_area, (li + 1) as i32, st.sigma_robust as f32, &st, valid);
        if is_acceptable(&r) {
            return r;
        }
        if r.stars.len() <= MAX_SANE_STARS && r.stars.len() > best.stars.len() {
            best = r;
        }
    }
    // 弥散饱和帧兜底档: 包围长曝帧星系/星云填满画面时鲁棒 σ 被
    // 结构残差抬高, 常规阶梯可零检出 (半合成 EV+2 帧实测 0 星),
    // 该帧必然被跳过。仅当最佳结果 <20 星 (本就不可用) 且
    // std < 1.3*sigma_robust (弥散结构抬高 MAD 本身; 半合成
    // EV+2 实测比值 0.88) 时才降阈值再试两档。云遮稀疏帧
    // std/sigma_robust 约 2.2 (合成回归实测), 不进兜底档,
    // 否则噪声被检成上千假星、帧质量剔帧失效。噪声星由
    // 对齐验收门拦截, 正常帧路径不变。
    if best.stars.len() < 20 && st.std < 1.3 * st.sigma_robust {
        for (li, lad) in [[2.0f32, 3.0, 2.0], [1.4, 2.1, 2.0]].iter().enumerate() {
            let thr = (st.sigma_robust * (lad[0] as f64)) as f32;
            let peak = (st.sigma_robust * (lad[1] as f64)) as f32;
            let r = run_level(&residual, w, h, thr, peak, lad[2] as i32,
                (LADDER.len() + li + 1) as i32, st.sigma_robust as f32, &st, valid);
            if is_acceptable(&r) {
                return r;
            }
            if r.stars.len() <= MAX_SANE_STARS && r.stars.len() > best.stars.len() {
                best = r;
            }
        }
    }
    best
}

fn checked_pixel_count(w: i32, h: i32) -> Option<usize> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let count = (w as usize).checked_mul(h as usize)?;
    if count > i32::MAX as usize {
        return None;
    }
    Some(count)
}

fn empty_detection() -> DetectionResult {
    DetectionResult {
        stars: Vec::new(),
        level: 0,
        sigma: 0.0,
        sigma_plain: 0.0,
        sigma_robust: 0.0,
        threshold: 0.0,
        min_peak: 0.0,
    }
}

fn is_acceptable(r: &DetectionResult) -> bool {
    r.stars.len() >= TARGET_STARS && r.stars.len() <= MAX_SANE_STARS
}

struct Stats {
    std: f64,
    sigma_robust: f64,
}

fn run_level(
    residual: &[f32],
    w: i32,
    h: i32,
    threshold: f32,
    min_peak: f32,
    min_area: i32,
    level: i32,
    sigma_used: f32,
    st: &Stats,
    valid: Option<&[u8]>,
) -> DetectionResult {
    let stars = flood_detect_masked(&mut residual.to_vec(), w, h, threshold, min_peak, min_area, valid);
    DetectionResult {
        stars,
        level,
        sigma: sigma_used,
        sigma_plain: st.std as f32,
        sigma_robust: st.sigma_robust as f32,
        threshold,
        min_peak,
    }
}

/// 鲁棒 σ 的量级自适应下限: 与数据量级成比例 (1e-7×scale),
/// 绝不引入与数据域无关的绝对常数 (旧兜底 1.0 在 [0,1] 线性域致命)。
/// `preferred` 为正时优先用它 (std 回退), 否则只留下限本身。
fn sigma_floor(scale: f64, preferred: f64) -> f64 {
    let floor = (1e-7 * scale.abs()).max(1e-12);
    if preferred.is_finite() && preferred > 0.0 {
        preferred.max(floor)
    } else {
        floor
    }
}

fn compute_stats(res: &[f32], w: i32, h: i32) -> Stats { compute_stats_masked(res, w, h, None) }

fn compute_stats_masked(res: &[f32], w: i32, h: i32, valid: Option<&[u8]>) -> Stats {
    // Keep the historical central sampling region, but guarantee at least one
    // sample for tiny images (the old integer truncation could produce cnt == 0).
    let x0 = w / 20;
    let y0 = h / 20;
    let x_end = (x0 + (w as f64 * 0.9) as i32).clamp(x0 + 1, w);
    let y_end = (y0 + (h as f64 * 0.9) as i32).clamp(y0 + 1, h);
    let mut sum = 0f64;
    let mut cnt = 0i64;
    let mut y = y0;
    while y < y_end {
        let base = (y * w) as usize;
        let mut x = x0;
        while x < x_end {
            let idx = base + x as usize;
            if valid.map_or(true, |m| m[idx] != 0) && res[idx].is_finite() {
                sum += res[idx] as f64;
                cnt += 1;
            }
            x += 1;
        }
        y += 1;
    }
    // checked by detect() for valid dimensions; retain a defensive fallback for
    // future direct/internal callers.
    if cnt == 0 {
        return Stats { std: 1.0, sigma_robust: 1.0 };
    }
    let mean = sum / (cnt as f64);
    let mut var = 0f64;
    let mut y = y0;
    while y < y_end {
        let base = (y * w) as usize;
        let mut x = x0;
        while x < x_end {
            let idx = base + x as usize;
            if valid.map_or(true, |m| m[idx] != 0) && res[idx].is_finite() {
                let d = (res[idx] as f64) - mean;
                var += d * d;
            }
            x += 1;
        }
        y += 1;
    }
    let std = (var / (cnt as f64)).sqrt();
    // 鲁棒 σ: 抽样中位数 + MAD
    let stride = ((cnt as f64 / 400000.0).sqrt() as i32).max(1);
    let cap = (cnt / (stride as i64)) as i32 + 2;
    let sample_width = x_end - x0;
    let mut samp: Vec<f32> = Vec::with_capacity(cap.max(0) as usize);
    let mut y = y0;
    while y < y_end {
        let base = (y * w) as usize;
        let mut x = x0;
        while x < x_end {
            let idx = ((y - y0) as i64) * (sample_width as i64) + ((x - x0) as i64);
            let pi = base + x as usize;
            if idx % (stride as i64) == 0 && (samp.len() as i32) < cap
                && valid.map_or(true, |m| m[pi] != 0) && res[pi].is_finite() {
                samp.push(res[pi]);
            }
            x += 1;
        }
        y += 1;
    }
    let m = samp.len();
    if m == 0 {
        // 无抽样时同量级兜底: 不再 max(1.0) (线性 [0,1] 域阈值 >1 零检出)。
        return Stats { std, sigma_robust: sigma_floor(std, std) };
    }
    samp.sort_by(|a, b| a.total_cmp(b));
    let med = samp[m / 2];
    let mut dev: Vec<f32> = samp.iter().map(|v| (v - med).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    let mad_sigma = 1.4826 * (dev[m / 2] as f64);
    // 量级自适应下限: 旧逻辑 sigma_r<1e-4 时退化 std 再兜底 1.0,
    // 线性低噪图 (σ~1e-5..1e-4, 如 SPCC R+G+B) 阈值被抬到 >1 零检出。
    // MAD>0 时原样保留 (仅防数值零); MAD==0 (过半样本同值, 量化/纯黑)
    // 才回退 std, std 也为 0 时给与数据量级成比例的极小下限。
    let scale = (med as f64).abs().max(std);
    let sigma_r = if mad_sigma > 0.0 {
        mad_sigma.max(sigma_floor(scale, mad_sigma))
    } else {
        sigma_floor(scale, std)
    };
    Stats { std, sigma_robust: sigma_r }
}

fn flood_detect(work: &mut [f32], w: i32, h: i32, threshold: f32, min_peak: f32, min_area: i32) -> Vec<Star> {
    flood_detect_masked(work, w, h, threshold, min_peak, min_area, None)
}

fn flood_detect_masked(work: &mut [f32], w: i32, h: i32, threshold: f32, min_peak: f32, min_area: i32, valid: Option<&[u8]>) -> Vec<Star> {
    let mut stars: Vec<Star> = Vec::new();
    let mut stack: Vec<i32> = vec![0; 8192];
    for sy in 0..h {
        let row_base = sy * w;
        for sx in 0..w {
            let start = row_base + sx;
            if valid.map_or(false, |m| m[start as usize] == 0) || !work[start as usize].is_finite() || work[start as usize] <= threshold {
                continue;
            }
            let mut sp = 0usize;
            stack[sp] = start;
            sp += 1;
            let (mut sum_v, mut sum_x, mut sum_y) = (0f64, 0f64, 0f64);
            let mut peak = 0f32;
            let mut area = 0i32;
            while sp > 0 {
                sp -= 1;
                let p = stack[sp];
                let v = work[p as usize];
                if valid.map_or(false, |m| m[p as usize] == 0) || !v.is_finite() || v <= threshold {
                    continue;
                }
                work[p as usize] = threshold - 1.0;
                let px = p % w;
                let py = p / w;
                sum_v += v as f64;
                sum_x += ((px as f64) + 0.5) * (v as f64);
                sum_y += ((py as f64) + 0.5) * (v as f64);
                if v > peak {
                    peak = v;
                }
                area += 1;
                if sp + 4 >= stack.len() {
                    let nl = stack.len() * 2;
                    stack.resize(nl, 0);
                }
                if px + 1 < w {
                    stack[sp] = p + 1;
                    sp += 1;
                }
                if px - 1 >= 0 {
                    stack[sp] = p - 1;
                    sp += 1;
                }
                if py + 1 < h {
                    stack[sp] = p + w;
                    sp += 1;
                }
                if py - 1 >= 0 {
                    stack[sp] = p - w;
                    sp += 1;
                }
            }
            if peak > min_peak && sum_v > 0.0 && area >= min_area && area <= MAX_AREA {
                stars.push(Star {
                    x: (sum_x / sum_v) as f32,
                    y: (sum_y / sum_v) as f32,
                    value: sum_v as f32,
                    peak,
                    area,
                });
            }
        }
    }
    stars.sort_by(|a, b| b.value.total_cmp(&a.value));
    stars
}

pub fn generate_sky_background(image: &[f32], w: i32, h: i32) -> Vec<f32> {
    let Some(pixel_count) = checked_pixel_count(w, h) else {
        return Vec::new();
    };
    if image.len() != pixel_count {
        return Vec::new();
    }
    let sw = (w / 8).max(1);
    let sh = (h / 8).max(1);
    let mut small = resize_bilinear(image, w, h, sw, sh);
    median_blur5(&mut small, sw, sh);
    let mut up = resize_bilinear(&small, sw, sh, w, h);
    gaussian_blur31(&mut up, w, h);
    up
}

pub fn resize_bilinear(src: &[f32], sw: i32, sh: i32, dw: i32, dh: i32) -> Vec<f32> {
    let Some(src_count) = checked_pixel_count(sw, sh) else {
        return Vec::new();
    };
    let Some(dst_count) = checked_pixel_count(dw, dh) else {
        return Vec::new();
    };
    if src.len() != src_count {
        return Vec::new();
    }
    let mut dst = vec![0f32; dst_count];
    let x_ratio = (sw as f32) / (dw as f32);
    let y_ratio = (sh as f32) / (dh as f32);
    for y in 0..dh {
        let fy = ((y as f32) + 0.5) * y_ratio - 0.5;
        let y1 = fy.floor() as i32;
        let wy = fy - (y1 as f32);
        let y1c = clamp_i(y1, 0, sh - 1);
        let y2c = clamp_i(y1 + 1, 0, sh - 1);
        for x in 0..dw {
            let fx = ((x as f32) + 0.5) * x_ratio - 0.5;
            let x1 = fx.floor() as i32;
            let wx = fx - (x1 as f32);
            let x1c = clamp_i(x1, 0, sw - 1);
            let x2c = clamp_i(x1 + 1, 0, sw - 1);
            let v00 = src[(y1c * sw + x1c) as usize];
            let v01 = src[(y1c * sw + x2c) as usize];
            let v10 = src[(y2c * sw + x1c) as usize];
            let v11 = src[(y2c * sw + x2c) as usize];
            dst[(y * dw + x) as usize] =
                (v00 * (1.0 - wx) + v01 * wx) * (1.0 - wy) + (v10 * (1.0 - wx) + v11 * wx) * wy;
        }
    }
    dst
}

fn median_blur5(img: &mut [f32], w: i32, h: i32) {
    let src = img.to_vec();
    let mut win = [0f32; 25];
    for y in 0..h {
        for x in 0..w {
            let mut n = 0;
            for dy in -2..=2 {
                let yy = clamp_i(y + dy, 0, h - 1);
                for dx in -2..=2 {
                    let xx = clamp_i(x + dx, 0, w - 1);
                    win[n] = src[(yy * w + xx) as usize];
                    n += 1;
                }
            }
            win.sort_by(|a, b| a.total_cmp(b));
            img[(y * w + x) as usize] = win[12];
        }
    }
}

pub fn gaussian_blur31(img: &mut [f32], w: i32, h: i32) {
    let Some(pixel_count) = checked_pixel_count(w, h) else {
        return;
    };
    if img.len() != pixel_count {
        return;
    }
    const R: i32 = 15;
    const SIGMA: f64 = 5.0;
    let mut kernel = [0f32; (2 * R + 1) as usize];
    let mut ksum = 0f32;
    for i in -R..=R {
        kernel[(i + R) as usize] = (-((i * i) as f64) / (2.0 * SIGMA * SIGMA)).exp() as f32;
        ksum += kernel[(i + R) as usize];
    }
    for k in kernel.iter_mut() {
        *k /= ksum;
    }
    let mut tmp = vec![0f32; (w * h) as usize];
    for y in 0..h {
        let base = (y * w) as usize;
        for x in 0..w {
            let mut acc = 0f32;
            for k in -R..=R {
                acc += kernel[(k + R) as usize] * img[base + clamp_i(x + k, 0, w - 1) as usize];
            }
            tmp[base + x as usize] = acc;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0f32;
            for k in -R..=R {
                acc += kernel[(k + R) as usize] * tmp[(clamp_i(y + k, 0, h - 1) * w + x) as usize];
            }
            img[(y * w + x) as usize] = acc;
        }
    }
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_rejects_non_positive_dimensions_without_panicking() {
        assert!(detect(&[], 0, 10, DEFAULT_THRESHOLD_COEFF).stars.is_empty());
        assert!(detect(&[], 10, -1, DEFAULT_THRESHOLD_COEFF).stars.is_empty());
    }

    #[test]
    fn detect_rejects_mismatched_input_length_without_panicking() {
        assert!(detect(&[0.0; 3], 2, 2, DEFAULT_THRESHOLD_COEFF).stars.is_empty());
    }

    #[test]
    fn tiny_valid_image_does_not_divide_by_zero() {
        let result = detect(&[0.0], 1, 1, DEFAULT_THRESHOLD_COEFF);
        assert!(result.stars.is_empty());
        assert!(result.sigma_robust.is_finite());
    }

    #[test]
    fn resize_rejects_invalid_dimensions_and_lengths() {
        assert!(resize_bilinear(&[1.0], 0, 1, 1, 1).is_empty());
        assert!(resize_bilinear(&[1.0], 2, 2, 1, 1).is_empty());
    }

    #[test]
    fn background_rejects_mismatched_input_length() {
        assert!(generate_sky_background(&[0.0], 2, 2).is_empty());
    }

    #[test]
    fn masked_detection_rejects_invalid_mask_length() {
        let out = detect_masked(&[0.0; 100], 10, 10, DEFAULT_THRESHOLD_COEFF, Some(&[1, 0]));
        assert!(out.stars.is_empty());
    }

    #[test]
    fn masked_detection_ignores_invalid_hot_pixel() {
        let mut img = vec![0.0f32; 64*64];
        img[32*64+32] = 10000.0;
        let mut mask = vec![1u8; img.len()];
        mask[32*64+32] = 0;
        let out = detect_masked(&img, 64, 64, DEFAULT_THRESHOLD_COEFF, Some(&mask));
        assert!(out.stars.is_empty());
    }

    #[test]
    fn masked_refinement_keeps_star_when_window_contains_invalid_pixel() {
        let w = 25usize;
        let mut gray = vec![0.0f32; w*w];
        for y in 0..w { for x in 0..w {
            let dx = x as f32 - 12.5;
            let dy = y as f32 - 12.5;
            gray[y*w+x] = (-(dx*dx+dy*dy)/8.0).exp();
        }}
        let star = Star { x: 12.5, y: 12.5, value: 1.0, peak: 1.0, area: 9 };
        let mut valid = vec![1u8; w*w];
        valid[12*w+12] = 0;
        let out = refine_stars_masked(&gray, 25, 25, &[star], 1.1, &valid);
        assert_eq!(out[0].x, star.x);
        assert_eq!(out[0].y, star.y);
    }

    #[test]
    fn masked_refinement_rejects_wrong_mask_length_safely() {
        let star = Star { x: 4.0, y: 4.0, value: 1.0, peak: 1.0, area: 3 };
        let out = refine_stars_masked(&[0.0; 81], 9, 9, &[star], 1.0, &[1, 1]);
        assert_eq!(out[0].x, star.x);
    }

    #[test]
    fn low_noise_linear_image_still_detects_stars() {
        // 线性 [0,1] 低噪: 背景 0.01, 噪声 σ≈2e-5, 星峰 0.005。
        // 旧 sigma_r<1e-4 退化 std/1.0 时阈值 >1, 零检出。
        let (w, h) = (256i32, 256i32);
        let mut img = vec![0.01f32; (w * h) as usize];
        let mut seed = 12345u64;
        for v in img.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let u = ((seed >> 33) as f64) / (1u64 << 31) as f64 - 0.5;
            *v += (u * 7e-5) as f32;
        }
        for k in 0..30 {
            let (cx, cy) = (20 + (k % 6) * 40, 20 + (k / 6) * 40);
            for dy in -4..=4 {
                for dx in -4..=4 {
                    let d2 = (dx * dx + dy * dy) as f32;
                    img[((cy + dy) * w + cx + dx) as usize] += 0.005 * (-d2 / 4.5).exp();
                }
            }
        }
        let out = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);
        assert!(out.sigma_robust < 1e-3, "sigma_robust={}", out.sigma_robust);
        assert!(out.stars.len() >= 20, "stars={}", out.stars.len());
    }

    #[test]
    fn refine_centroid_rejects_non_finite_pixels() {
        let (w, h) = (25i32, 25i32);
        let mut img = vec![0.0f32; (w * h) as usize];
        for y in 0..h { for x in 0..w {
            let dx = x as f32 - 12.5;
            let dy = y as f32 - 12.5;
            img[(y * w + x) as usize] = (-(dx * dx + dy * dy) / 8.0).exp();
        }}
        assert!(refine_centroid(&img, w, h, 12.5, 12.5, 1.5).is_some());
        img[(12 * w + 12) as usize] = f32::NAN;
        assert!(refine_centroid(&img, w, h, 12.5, 12.5, 1.5).is_none());
        assert!(refine_centroid(&img, w, h, f32::NAN, 12.5, 1.5).is_none());
    }
}


/// 高斯加权迭代质心 (子像素精修)。
///
/// `flood_detect` 的质心是"阈值以上连通区域的亮度加权平均": 区域形状随亮度/噪声起伏,
/// 阈值截断把暗星的翼砍掉、把噪声尖峰拉进来, 位置误差远大于光子噪声的理论下限。
/// 这里在已知近似位置 (x, y)、近似 PSF 宽度 sigma 上做匹配滤波式质心:
/// 减去窗口边缘一圈的中位数作局部背景, 以 sigma 宽的高斯为权重迭代到收敛。
/// 坐标约定同 `flood_detect` (像素 i 的中心在 i+0.5)。窗口越界或通量非正时返回 None。
pub fn refine_centroid(img: &[f32], w: i32, h: i32, x: f32, y: f32, sigma: f32) -> Option<(f32, f32)> {
    if !x.is_finite() || !y.is_finite() || !sigma.is_finite() {
        return None;
    }
    let Some(n) = checked_pixel_count(w, h) else { return None };
    if img.len() != n {
        return None;
    }
    let sig = sigma.clamp(0.6, 6.0);
    let r = (3.0 * sig).ceil() as i32 + 2;
    let (mut cx, mut cy) = (x as f64, y as f64);
    for _ in 0..6 {
        let ix = cx.floor() as i32;
        let iy = cy.floor() as i32;
        if ix - r < 0 || iy - r < 0 || ix + r >= w || iy + r >= h {
            return None;
        }
        // 局部背景: 窗口最外一圈的中位数
        let mut ring: Vec<f32> = Vec::with_capacity((8 * r) as usize);
        for d in -r..=r {
            ring.push(img[((iy - r) * w + ix + d) as usize]);
            ring.push(img[((iy + r) * w + ix + d) as usize]);
            if d > -r && d < r {
                ring.push(img[((iy + d) * w + ix - r) as usize]);
                ring.push(img[((iy + d) * w + ix + r) as usize]);
            }
        }
        if ring.iter().any(|v| !v.is_finite()) {
            return None;
        }
        ring.sort_by(|a, b| a.total_cmp(b));
        let bg = ring[ring.len() / 2] as f64;
        let inv = 1.0 / (2.0 * (sig as f64) * (sig as f64));
        let (mut sf, mut sx, mut sy) = (0f64, 0f64, 0f64);
        for yy in (iy - r + 1)..=(iy + r - 1) {
            for xx in (ix - r + 1)..=(ix + r - 1) {
                let px = xx as f64 + 0.5;
                let py = yy as f64 + 0.5;
                let d2 = (px - cx) * (px - cx) + (py - cy) * (py - cy);
                let wgt = (-d2 * inv).exp();
                let pix = img[(yy * w + xx) as usize];
                if !pix.is_finite() {
                    return None;
                }
                let v = (pix as f64 - bg) * wgt;
                sf += v;
                sx += v * px;
                sy += v * py;
            }
        }
        // NaN 时 sf<=0.0 为 false, 旧逻辑会返回 Some((NaN,NaN)) 靠外层碰巧拦截。
        if !sf.is_finite() || sf <= 0.0 || !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        let (nx, ny) = (sx / sf, sy / sf);
        if !nx.is_finite() || !ny.is_finite() {
            return None;
        }
        let (dx, dy) = ((nx - cx).clamp(-1.0, 1.0), (ny - cy).clamp(-1.0, 1.0));
        cx += dx;
        cy += dy;
        if dx.abs() < 1e-3 && dy.abs() < 1e-3 {
            break;
        }
    }
    if cx.is_finite() && cy.is_finite() {
        Some((cx as f32, cy as f32))
    } else {
        None
    }
}

/// 对检测到的全部星点做高斯加权质心精修。位置变动超过 1.5 px (多半滑到了邻星)
/// 或窗口越界的星点保持原值。亮度/峰值/面积不变。
pub fn refine_stars(gray: &[f32], w: i32, h: i32, stars: &[Star], sigma: f32) -> Vec<Star> {
    stars
        .iter()
        .map(|s| match refine_centroid(gray, w, h, s.x, s.y, sigma) {
            Some((rx, ry)) if (rx - s.x).hypot(ry - s.y) <= 1.5 => Star { x: rx, y: ry, ..*s },
            _ => *s,
        })
        .collect()
}

/// Mask-aware centroid refinement. A centroid window is refined only when every
/// pixel used by the local-background ring and weighted core is valid. This is
/// deliberately conservative: partial windows retain the original detection
/// rather than allowing masked pixels to bias the centroid.
pub fn refine_stars_masked(
    gray: &[f32], w: i32, h: i32, stars: &[Star], sigma: f32, valid: &[u8],
) -> Vec<Star> {
    let Some(n) = checked_pixel_count(w, h) else { return stars.to_vec(); };
    if gray.len() != n || valid.len() != n {
        return stars.to_vec();
    }
    let r = (3.0 * sigma.clamp(0.6, 6.0)).ceil() as i32 + 2;
    stars.iter().map(|s| {
        let ix = s.x.floor() as i32;
        let iy = s.y.floor() as i32;
        if ix - r < 0 || iy - r < 0 || ix + r >= w || iy + r >= h {
            return *s;
        }
        for yy in (iy-r)..=(iy+r) {
            let start = (yy * w + ix-r) as usize;
            let end = start + (2*r+1) as usize;
            if valid[start..end].iter().any(|&v| v == 0) {
                return *s;
            }
        }
        match refine_centroid(gray, w, h, s.x, s.y, sigma) {
            Some((rx, ry)) if (rx-s.x).hypot(ry-s.y) <= 1.5 => Star { x: rx, y: ry, ..*s },
            _ => *s,
        }
    }).collect()

}
