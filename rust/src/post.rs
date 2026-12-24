//! 后处理共享数值工具 + 8 位管线 (预览回退路径) 的 PostProcess 移植。
//! 公式逐式对照 Java 版 PostProcess / SeqEngine。

// ---------- 基础工具 ----------

pub fn clamp_d(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

pub fn clamp255(v: i32) -> i32 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v
    }
}

pub fn clamp_idx(i: i32, size: i32) -> i32 {
    if i < 0 {
        0
    } else if i >= size {
        size - 1
    } else {
        i
    }
}

/// Java PostProcess.medianOf: 排序后奇数取中位, 偶数取中间两数均值。
pub fn median_of(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// f32 中位 (排序取 [n/2], 与 Java Arrays.sort 后取中位一致)。
pub fn median_f32(v: &mut [f32]) -> f32 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

pub const BAYER8: [i32; 64] = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60,
    28, 52, 20, 62, 30, 54, 22, 3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15,
    47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
];

/// 可分离 box blur (滑动窗口, 边缘复制)。
pub fn box_blur(src: &[f32], w: i32, h: i32, radius: i32) -> Vec<f32> {
    let mut tmp = vec![0f32; src.len()];
    let mut dst = vec![0f32; src.len()];
    box_blur_into(src, w, h, radius, &mut tmp, &mut dst);
    dst
}

pub fn box_blur_into(src: &[f32], w: i32, h: i32, radius: i32, tmp: &mut [f32], dst: &mut [f32]) {
    let win = (2 * radius + 1) as f32;
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 {
        return;
    }
    let r = radius.max(0) as usize;
    // v67.4.3 提速 (与旧实现逐位相同): 每个输出的 f32 加减序列与旧版完全一致
    // (初值按 k=-r..=r 顺序累加, 之后逐步 "减 x-r、加 x+r+1"), 只是去掉逐样本钳位
    // 并让纵向一遍按行 (连续内存) 推进、各列互不依赖。见 box_blur_fast_is_bit_identical。
    // ---- 横向: P[j] = row[clamp(j - r)], 则 src[clamp(k)] = P[k + r] ----
    let mut padded = vec![0f32; w + 2 * r + 1];
    for y in 0..h {
        let base = y * w;
        let row = &src[base..base + w];
        for (j, p) in padded.iter_mut().enumerate() {
            let xi = (j as i64 - r as i64).clamp(0, w as i64 - 1) as usize;
            *p = row[xi];
        }
        let mut acc = 0f32;
        for k in 0..=(2 * r) {
            acc += padded[k];
        }
        for x in 0..w {
            tmp[base + x] = acc / win;
            acc -= padded[x];
            acc += padded[x + 2 * r + 1];
        }
    }
    // ---- 纵向: 每列一个累加器, 按行推进 ----
    let mut acc = vec![0f32; w];
    let row_of = |i: i64| -> usize { (i.clamp(0, h as i64 - 1)) as usize * w };
    for k in -(r as i64)..=(r as i64) {
        let rb = row_of(k);
        for (a, &t) in acc.iter_mut().zip(tmp[rb..rb + w].iter()) {
            *a += t;
        }
    }
    for y in 0..h {
        let db = y * w;
        for (o, &a) in dst[db..db + w].iter_mut().zip(acc.iter()) {
            *o = a / win;
        }
        let rm = row_of(y as i64 - r as i64);
        let rp = row_of(y as i64 + r as i64 + 1);
        for ((a, &m), &p) in acc.iter_mut().zip(tmp[rm..rm + w].iter()).zip(tmp[rp..rp + w].iter()) {
            *a -= m;
            *a += p;
        }
    }
}

/// 旧实现, 仅作位等值对照。
#[cfg(test)]
fn box_blur_reference(src: &[f32], w: i32, h: i32, radius: i32) -> Vec<f32> {
    let mut tmp = vec![0f32; src.len()];
    let mut dst = vec![0f32; src.len()];
    let win = (2 * radius + 1) as f32;
    let (w, h) = (w as usize, h as usize);
    for y in 0..h {
        let base = y * w;
        let mut acc = 0f32;
        for k in -radius..=radius {
            acc += src[base + clamp_idx(k, w as i32) as usize];
        }
        for x in 0..w {
            tmp[base + x] = acc / win;
            acc -= src[base + clamp_idx(x as i32 - radius, w as i32) as usize];
            acc += src[base + clamp_idx(x as i32 + radius + 1, w as i32) as usize];
        }
    }
    for x in 0..w {
        let mut acc = 0f32;
        for k in -radius..=radius {
            acc += tmp[clamp_idx(k, h as i32) as usize * w + x];
        }
        for y in 0..h {
            dst[y * w + x] = acc / win;
            acc -= tmp[clamp_idx(y as i32 - radius, h as i32) as usize * w + x];
            acc += tmp[clamp_idx(y as i32 + radius + 1, h as i32) as usize * w + x];
        }
    }
    dst
}

#[cfg(test)]
mod box_fast_tests {
    use super::*;

    #[test]
    fn box_blur_fast_is_bit_identical_to_reference() {
        let mut seed = 777u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f32 / (1u64 << 31) as f32 - 0.3) * 5.1
        };
        // 含半径大于图像尺寸的情形
        for &(w, h) in &[(1, 1), (2, 7), (9, 4), (50, 33), (257, 130)] {
            let src: Vec<f32> = (0..w * h).map(|_| rnd()).collect();
            for &r in &[1, 2, 4, 10, 36, 108, 288] {
                let a = box_blur(&src, w as i32, h as i32, r);
                let b = box_blur_reference(&src, w as i32, h as i32, r);
                for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    assert_eq!(x.to_bits(), y.to_bits(), "w={} h={} r={} idx={}: {} vs {}", w, h, r, i, x, y);
                }
            }
        }
    }
}

/// 3×3 中值滤波 (单通道), 边缘复制。
pub fn median3(src: &[f32], w: i32, h: i32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0f32; w * h];
    let mut t = [0f32; 9];
    for y in 0..h {
        for x in 0..w {
            let mut c = 0;
            for dy in -1..=1 {
                let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                for dx in -1..=1 {
                    let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                    t[c] = src[yy * w + xx];
                    c += 1;
                }
            }
            for i in 1..9 {
                let v = t[i];
                let mut k = i as i32 - 1;
                while k >= 0 && t[k as usize] > v {
                    t[(k + 1) as usize] = t[k as usize];
                    k -= 1;
                }
                t[(k + 1) as usize] = v;
            }
            out[y * w + x] = t[4];
        }
    }
    out
}

/// σ≈1.2 的可分离高斯模糊 (核半径 3)。
pub fn gauss_blur12(src: &[f32], w: i32, h: i32) -> Vec<f32> {
    let mut k = [0f64; 7];
    let mut ks = 0f64;
    for i in -3..=3 {
        k[(i + 3) as usize] = (-((i * i) as f64) / (2.0 * 1.2 * 1.2)).exp();
        ks += k[(i + 3) as usize];
    }
    for i in 0..7 {
        k[i] /= ks;
    }
    let (w, h) = (w as usize, h as usize);
    let mut tmp = vec![0f32; w * h];
    let mut dst = vec![0f32; w * h];
    for y in 0..h {
        let base = y * w;
        for x in 0..w {
            let mut acc = 0f64;
            for i in -3..=3 {
                acc += k[(i + 3) as usize] * src[base + clamp_idx(x as i32 + i, w as i32) as usize] as f64;
            }
            tmp[base + x] = acc as f32;
        }
    }
    for x in 0..w {
        for y in 0..h {
            let mut acc = 0f64;
            for i in -3..=3 {
                acc += k[(i + 3) as usize] * tmp[clamp_idx(y as i32 + i, h as i32) as usize * w + x] as f64;
            }
            dst[y * w + x] = acc as f32;
        }
    }
    dst
}

/// 高斯核 (半径 ceil(3σ), 归一化)。快慢两版实现共用, 保证核逐位相同。
fn gauss_kernel(sigma: f64) -> (i32, Vec<f64>) {
    let rad = ((3.0 * sigma).ceil() as i32).max(1);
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
    (rad, k)
}

/// 任意 σ 的可分离高斯模糊 (核半径 ceil(3σ), 边缘复制, f64 累加)。
/// v3.1.4 色度金字塔与逐帧色度面平滑共用。
///
/// v67.4.3 提速 (与旧实现**逐位相同**): 旧版纵向一遍按列访问 (步长 = 行宽,
/// 缓存几乎全部失效) 且每个抽头都做边界钳位。现在两遍都改成"抽头在外层、
/// 像素在内层"的行式累加: 每个输出像素仍按 i = -rad..=rad 的同一顺序、同样
/// 的 f64 乘加累计 (无 FMA, 无重排), 结果与旧实现位对位一致
/// (见测试 `gauss_blur_fast_is_bit_identical_to_reference`)。
pub fn gauss_blur_sep(src: &[f32], w: i32, h: i32, sigma: f64) -> Vec<f32> {
    let (rad, k) = gauss_kernel(sigma);
    let (w, h) = (w as usize, h as usize);
    let mut tmp = vec![0f32; w * h];
    let mut dst = vec![0f32; w * h];
    if w == 0 || h == 0 {
        return dst;
    }
    let r = rad as usize;
    // ---- 横向: 每行先做"边缘复制"的 f64 副本, 再按抽头累加 ----
    let mut padded = vec![0f64; w + 2 * r];
    let mut acc = vec![0f64; w];
    for y in 0..h {
        let base = y * w;
        let row = &src[base..base + w];
        for (j, p) in padded.iter_mut().enumerate() {
            // padded[j] 对应 x' = j - r, 钳位到 [0, w-1]
            let xi = (j as i64 - r as i64).clamp(0, w as i64 - 1) as usize;
            *p = row[xi] as f64;
        }
        for a in acc.iter_mut() {
            *a = 0.0;
        }
        for (t, &kv) in k.iter().enumerate() {
            // 抽头 i = t - rad, 采样 x + i => padded[x + i + r] = padded[x + t]
            let seg = &padded[t..t + w];
            for (a, &pv) in acc.iter_mut().zip(seg.iter()) {
                *a += kv * pv;
            }
        }
        for (o, &a) in tmp[base..base + w].iter_mut().zip(acc.iter()) {
            *o = a as f32;
        }
    }
    // ---- 纵向: 按输出行累加, 每个抽头读取一整行 (连续内存) ----
    for y in 0..h {
        for a in acc.iter_mut() {
            *a = 0.0;
        }
        for (t, &kv) in k.iter().enumerate() {
            let yy = (y as i64 + t as i64 - rad as i64).clamp(0, h as i64 - 1) as usize;
            let row = &tmp[yy * w..yy * w + w];
            for (a, &tv) in acc.iter_mut().zip(row.iter()) {
                *a += kv * tv as f64;
            }
        }
        let base = y * w;
        for (o, &a) in dst[base..base + w].iter_mut().zip(acc.iter()) {
            *o = a as f32;
        }
    }
    dst
}

/// 旧实现 (逐像素钳位 + 按列访问), 仅作位等值对照。
#[cfg(test)]
fn gauss_blur_sep_reference(src: &[f32], w: i32, h: i32, sigma: f64) -> Vec<f32> {
    let (rad, k) = gauss_kernel(sigma);
    let (w, h) = (w as usize, h as usize);
    let mut tmp = vec![0f32; w * h];
    let mut dst = vec![0f32; w * h];
    for y in 0..h {
        let base = y * w;
        for x in 0..w {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * src[base + clamp_idx(x as i32 + i, w as i32) as usize] as f64;
            }
            tmp[base + x] = acc as f32;
        }
    }
    for x in 0..w {
        for y in 0..h {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * tmp[clamp_idx(y as i32 + i, h as i32) as usize * w + x] as f64;
            }
            dst[y * w + x] = acc as f32;
        }
    }
    dst
}

#[cfg(test)]
mod gauss_fast_tests {
    use super::*;

    #[test]
    fn gauss_blur_fast_is_bit_identical_to_reference() {
        // 含图像比核还窄/还矮的情形 (边缘复制占主导) 与常规尺寸
        let mut seed = 12345u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 3.7
        };
        for &(w, h) in &[(1, 1), (3, 5), (17, 9), (64, 40), (301, 123)] {
            let src: Vec<f32> = (0..w * h).map(|_| rnd()).collect();
            for &sg in &[0.4, 1.5, 3.0, 6.0, 12.0, 24.0] {
                let a = gauss_blur_sep(&src, w as i32, h as i32, sg);
                let b = gauss_blur_sep_reference(&src, w as i32, h as i32, sg);
                assert_eq!(a.len(), b.len());
                for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    assert_eq!(x.to_bits(), y.to_bits(), "w={} h={} σ={} idx={}: {} vs {}", w, h, sg, i, x, y);
                }
            }
        }
    }
}

/// 背景层: 8px 块 40 百分位下采样 -> 双线性上采样 -> box 半径 4 平滑。
pub fn background_layer(ch: &[f32], w: i32, h: i32) -> Vec<f32> {
    let block = 8i32;
    let gw = (w + block - 1) / block;
    let gh = (h + block - 1) / block;
    let mut grid = vec![0f32; (gw * gh) as usize];
    let mut buf = vec![0f32; (block * block) as usize];
    for gy in 0..gh {
        let y0 = gy * block;
        let y1 = (h).min(y0 + block);
        for gx in 0..gw {
            let x0 = gx * block;
            let x1 = (w).min(x0 + block);
            let mut n = 0usize;
            for y in y0..y1 {
                let base = (y * w) as usize;
                for x in x0..x1 {
                    buf[n] = ch[base + x as usize];
                    n += 1;
                }
            }
            buf[..n].sort_by(|a, b| a.total_cmp(b));
            grid[(gy * gw + gx) as usize] = buf[((0.40 * n as f64) as usize).min(n - 1)];
        }
    }
    let mut out = vec![0f32; (w * h) as usize];
    for y in 0..h {
        let fy = clamp_d((y as f64 + 0.5) * gh as f64 / h as f64 - 0.5, 0.0, (gh - 1) as f64);
        let gy0 = fy.floor() as i32;
        let gy1 = (gh - 1).min(gy0 + 1);
        let ty = fy - gy0 as f64;
        let base = (y * w) as usize;
        for x in 0..w {
            let fx = clamp_d((x as f64 + 0.5) * gw as f64 / w as f64 - 0.5, 0.0, (gw - 1) as f64);
            let gx0 = fx.floor() as i32;
            let gx1 = (gw - 1).min(gx0 + 1);
            let tx = fx - gx0 as f64;
            let g = |gy: i32, gx: i32| grid[(gy * gw + gx) as usize] as f64;
            out[base + x as usize] = ((g(gy0, gx0) * (1.0 - tx) + g(gy0, gx1) * tx) * (1.0 - ty)
                + (g(gy1, gx0) * (1.0 - tx) + g(gy1, gx1) * tx) * ty) as f32;
        }
    }
    box_blur(&out, w, h, 4)
}

/// 8 位版鲁棒背景估计: 64px 格暗半区逐通道均值 -> 格中位。失败返回 None。
pub fn estimate_background(px: &[i32], w: i32, h: i32) -> Option<[f64; 3]> {
    let cell = 64i32;
    let gw = w / cell;
    let gh = h / cell;
    if gw < 2 || gh < 2 {
        return None;
    }
    let mut cells: Vec<[f64; 3]> = Vec::new();
    let mut lums = vec![0f32; (cell * cell) as usize];
    for gy in 0..gh {
        for gx in 0..gw {
            let mut k = 0usize;
            for y in gy * cell..(gy + 1) * cell {
                let base = (y * w + gx * cell) as usize;
                for x in 0..cell {
                    let p = px[base + x as usize];
                    lums[k] = 0.299 * ((p >> 16) & 0xFF) as f32 + 0.587 * ((p >> 8) & 0xFF) as f32
                        + 0.114 * (p & 0xFF) as f32;
                    k += 1;
                }
            }
            let mut sorted = lums.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let med = sorted[sorted.len() / 2];
            let (mut sr, mut sg, mut sb) = (0f64, 0f64, 0f64);
            let mut cnt = 0i32;
            let mut k = 0usize;
            for y in gy * cell..(gy + 1) * cell {
                let base = (y * w + gx * cell) as usize;
                for x in 0..cell {
                    let lum = lums[k];
                    k += 1;
                    if lum > med {
                        continue;
                    }
                    let p = px[base + x as usize];
                    sr += ((p >> 16) & 0xFF) as f64;
                    sg += ((p >> 8) & 0xFF) as f64;
                    sb += (p & 0xFF) as f64;
                    cnt += 1;
                }
            }
            if cnt > cell * cell / 4 {
                cells.push([sr / cnt as f64, sg / cnt as f64, sb / cnt as f64]);
            }
        }
    }
    if cells.len() < 8 {
        return None;
    }
    let mut out = [0f64; 3];
    for c in 0..3 {
        let mut v: Vec<f64> = cells.iter().map(|e| e[c]).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        out[c] = v[v.len() / 2];
    }
    Some(out)
}

/// float 版鲁棒背景估计: 64px 格逐通道中位 -> 格中位。失败返回 None。
pub fn estimate_background_f(
    r: &[f32],
    g: &[f32],
    b: &[f32],
    w: i32,
    h: i32,
) -> Option<[f64; 3]> {
    let cell = 64i32;
    let gw = w / cell;
    let gh = h / cell;
    if gw < 2 || gh < 2 {
        return None;
    }
    let chs: [&[f32]; 3] = [r, g, b];
    let mut cells: Vec<[f64; 3]> = Vec::new();
    let mut vals = vec![0f32; (cell * cell) as usize];
    for gy in 0..gh {
        for gx in 0..gw {
            let mut cell_med = [0f64; 3];
            for c in 0..3 {
                let mut k = 0usize;
                for y in gy * cell..(gy + 1) * cell {
                    let base = (y * w + gx * cell) as usize;
                    for x in 0..cell {
                        vals[k] = chs[c][base + x as usize];
                        k += 1;
                    }
                }
                let mut sorted = vals.clone();
                sorted.sort_by(|a, b| a.total_cmp(b));
                cell_med[c] = sorted[k / 2] as f64;
            }
            cells.push(cell_med);
        }
    }
    if cells.len() < 8 {
        return None;
    }
    let mut out = [0f64; 3];
    for c in 0..3 {
        let mut v: Vec<f64> = cells.iter().map(|e| e[c]).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        out[c] = v[v.len() / 2];
    }
    Some(out)
}

/// 鲁棒平面拟合: 加权最小二乘 + MAD 剔除 (阈值 max(2.5σMAD, 2))。
pub fn fit_plane_robust(x: &[f64], y: &[f64], v: &[f64], wgt: &[f64]) -> Option<[f64; 3]> {
    let m = x.len();
    let mut inlier = vec![true; m];
    let mut coef: Option<[f64; 3]> = None;
    for _ in 0..4 {
        coef = fit_plane(x, y, v, wgt, &inlier);
        let coef = coef?;
        let mut res: Vec<f64> = Vec::new();
        for i in 0..m {
            if inlier[i] {
                res.push((v[i] - (coef[0] + coef[1] * x[i] + coef[2] * y[i])).abs());
            }
        }
        let cnt = res.len();
        let mut sorted = res.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let mad = sorted[cnt / 2];
        let thr = (2.5 * 1.4826 * mad).max(2.0);
        let mut changed = false;
        for i in 0..m {
            if inlier[i] && (v[i] - (coef[0] + coef[1] * x[i] + coef[2] * y[i])).abs() > thr {
                inlier[i] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    coef
}

fn fit_plane(
    x: &[f64],
    y: &[f64],
    v: &[f64],
    wgt: &[f64],
    inlier: &[bool],
) -> Option<[f64; 3]> {
    let (mut sw, mut sx, mut sy, mut sxx, mut sxy, mut syy, mut sv, mut sxv, mut syv) =
        (0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for i in 0..x.len() {
        if !inlier[i] {
            continue;
        }
        let wi = wgt[i];
        sw += wi;
        sx += wi * x[i];
        sy += wi * y[i];
        sxx += wi * x[i] * x[i];
        sxy += wi * x[i] * y[i];
        syy += wi * y[i] * y[i];
        sv += wi * v[i];
        sxv += wi * x[i] * v[i];
        syv += wi * y[i] * v[i];
    }
    let a = [[sw, sx, sy], [sx, sxx, sxy], [sy, sxy, syy]];
    let b = [sv, sxv, syv];
    let mut mm = [[0f64; 4]; 3];
    for i in 0..3 {
        mm[i][0] = a[i][0];
        mm[i][1] = a[i][1];
        mm[i][2] = a[i][2];
        mm[i][3] = b[i];
    }
    for col in 0..3 {
        let mut piv = col;
        for r in col + 1..3 {
            if mm[r][col].abs() > mm[piv][col].abs() {
                piv = r;
            }
        }
        if mm[piv][col].abs() < 1e-12 {
            return None;
        }
        mm.swap(col, piv);
        for r in col + 1..3 {
            let f = mm[r][col] / mm[col][col];
            for c in col..4 {
                mm[r][c] -= f * mm[col][c];
            }
        }
    }
    let mut out = [0f64; 3];
    for i in (0..3).rev() {
        let mut s = mm[i][3];
        for c in i + 1..3 {
            s -= mm[i][c] * out[c];
        }
        out[i] = s / mm[i][i];
    }
    Some(out)
}

// ---------- 流星融合常量 (8 位与线性共用部分) ----------

pub const METEOR_RATIO: f32 = 1.5;
pub const METEOR_OFFSET: f32 = 20.0;
pub const METEOR_OFFSET_MIN_SCALE: f32 = 0.35;
pub const WEAK_RATIO: f32 = 1.15;
pub const WEAK_OFFSET: f32 = 8.0;
pub const WEAK_MIN_DIAG: i32 = 25;
pub const WEAK_MIN_PIXELS: i32 = 10;
pub const WEAK_MAX_PIXELS: i32 = 6000;
pub const WEAK_MAX_COUNT_PER_DIAG: f32 = 6.0;
pub const WEAK_MIN_MED_COV: f64 = 0.5;
/// 弱流星候选连通域的协方差主/次轴比下限；抑制紧凑噪声团，保留任意方向的细长轨迹。
pub const WEAK_MIN_ASPECT: f64 = 2.0;

// 线性域
pub const METEOR_RATIO_F: f32 = 2.2;
pub const WEAK_RATIO_F: f32 = 1.5;
pub const METEOR_K1: f32 = 1.2;
pub const METEOR_K2: f32 = 0.5;
pub const METEOR_NS1: f32 = 4.0;
pub const METEOR_NS2: f32 = 3.2;

#[derive(Debug, Default, Clone, Copy)]
pub struct WeakStats {
    pub candidates: i32,
    pub kept_pixels: i32,
    pub kept_components: i32,
    pub rejected_components: i32,
}

/// 8 连通域标记 (并查集两遍法; 与 Java 洪泛填充得到同一分量划分)。
/// 返回 (labels, 分量像素列表)。labels 中 -1 = 非候选。
pub fn label_components(cand: &[bool], w: i32, h: i32) -> (Vec<i32>, Vec<Vec<i32>>) {
    let total = (w * h) as usize;
    let mut parent: Vec<i32> = Vec::new();
    let mut labels = vec![-1i32; total];
    let wu = w as usize;
    fn find(parent: &mut Vec<i32>, mut a: i32) -> i32 {
        while parent[a as usize] != a {
            parent[a as usize] = parent[parent[a as usize] as usize];
            a = parent[a as usize];
        }
        a
    }
    for y in 0..h as usize {
        for x in 0..wu {
            let j = y * wu + x;
            if !cand[j] {
                continue;
            }
            let mut nb: [i32; 4] = [-1; 4];
            let mut nn = 0;
            // 左, 左上, 上, 右上
            if x > 0 && labels[j - 1] >= 0 {
                nb[nn] = labels[j - 1];
                nn += 1;
            }
            if y > 0 {
                if labels[j - wu] >= 0 {
                    nb[nn] = labels[j - wu];
                    nn += 1;
                }
                if x > 0 && labels[j - wu - 1] >= 0 {
                    nb[nn] = labels[j - wu - 1];
                    nn += 1;
                }
                if x + 1 < wu && labels[j - wu + 1] >= 0 {
                    nb[nn] = labels[j - wu + 1];
                    nn += 1;
                }
            }
            if nn == 0 {
                labels[j] = parent.len() as i32;
                parent.push(parent.len() as i32);
            } else {
                let mut mn = nb[0];
                for i in 1..nn {
                    if nb[i] < mn {
                        mn = nb[i];
                    }
                }
                labels[j] = mn;
                for i in 0..nn {
                    let ra = find(&mut parent, mn);
                    let rb = find(&mut parent, nb[i]);
                    if ra != rb {
                        parent[rb as usize] = ra;
                    }
                }
            }
        }
    }
    // 归并为紧凑分量列表
    let mut root_to_idx: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
    let mut comps: Vec<Vec<i32>> = Vec::new();
    for j in 0..total {
        if labels[j] < 0 {
            continue;
        }
        let r = find(&mut parent, labels[j]);
        let idx = *root_to_idx.entry(r).or_insert_with(|| {
            comps.push(Vec::new());
            comps.len() - 1
        });
        comps[idx].push(j as i32);
        labels[j] = idx as i32;
    }
    (labels, comps)
}

/// 分量线状检验 (8 位与线性共用): 返回是否保留。
pub fn weak_component_keep(comp: &[i32], cov_at: impl Fn(i32) -> f64, w: i32) -> bool {
    let (mut minx, mut maxx, mut miny, mut maxy) = (i32::MAX, 0i32, i32::MAX, 0i32);
    let mut covs: Vec<f64> = Vec::with_capacity(comp.len());
    for &j in comp {
        let cx = j % w;
        let cy = j / w;
        if cx < minx {
            minx = cx;
        }
        if cx > maxx {
            maxx = cx;
        }
        if cy < miny {
            miny = cy;
        }
        if cy > maxy {
            maxy = cy;
        }
        covs.push(cov_at(j));
    }
    let diag = (((maxx - minx) as f64).powi(2) + ((maxy - miny) as f64).powi(2)).sqrt();
    let n = comp.len() as i32;
    diag >= WEAK_MIN_DIAG as f64
        && n >= WEAK_MIN_PIXELS
        && n <= WEAK_MAX_PIXELS
        && (n as f32) <= WEAK_MAX_COUNT_PER_DIAG * diag as f32 + 40.0
        && median_of(&mut covs) >= WEAK_MIN_MED_COV
}

// ---------- 8 位管线操作 (packed ARGB i32 平面) ----------

pub fn argb_r(p: i32) -> i32 {
    (p >> 16) & 0xFF
}
pub fn argb_g(p: i32) -> i32 {
    (p >> 8) & 0xFF
}
pub fn argb_b(p: i32) -> i32 {
    p & 0xFF
}
pub fn pack_argb(r: i32, g: i32, b: i32) -> i32 {
    (0xFF000000u32 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32) as i32
}

/// 浮点加权累加 -> 8 位像素 (Bayer 有序抖动)。
/// 对已经归一化的 RGB 均值平面做 Bayer 抖动量化；valid_w 仅用于判断像素是否有有效样本，
/// 避免调用方为了传入 0/1 权重而额外创建一张全尺寸平面。
pub fn assemble_mean_dithered(
    mean_r: &[f32],
    mean_g: &[f32],
    mean_b: &[f32],
    valid_w: &[f32],
    w: i32,
    h: i32,
) -> Vec<i32> {
    let mut out = vec![0i32; (w * h) as usize];
    for y in 0..h as usize {
        let base = y * w as usize;
        for x in 0..w as usize {
            let j = base + x;
            if !(valid_w[j] > 0.0) {
                out[j] = pack_argb(0, 0, 0);
                continue;
            }
            let dith = (BAYER8[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
            let r = clamp255((mean_r[j] as f64 + dith).floor() as i32);
            let g = clamp255((mean_g[j] as f64 + dith).floor() as i32);
            let b = clamp255((mean_b[j] as f64 + dith).floor() as i32);
            out[j] = pack_argb(r, g, b);
        }
    }
    out
}

/// 对所有像素使用同一个正权重做 Bayer 抖动量化，避免为常量权重分配全尺寸 Vec。
pub fn assemble_dithered_const_weight(
    sum_r: &[f32],
    sum_g: &[f32],
    sum_b: &[f32],
    weight: f32,
    w: i32,
    h: i32,
) -> Vec<i32> {
    let mut out = vec![0i32; (w * h) as usize];
    if !(weight > 0.0) {
        return out;
    }
    for y in 0..h as usize {
        let base = y * w as usize;
        for x in 0..w as usize {
            let j = base + x;
            let dith = (BAYER8[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
            let r = clamp255(((sum_r[j] / weight) as f64 + dith).floor() as i32);
            let g = clamp255(((sum_g[j] / weight) as f64 + dith).floor() as i32);
            let b = clamp255(((sum_b[j] / weight) as f64 + dith).floor() as i32);
            out[j] = pack_argb(r, g, b);
        }
    }
    out
}

pub fn assemble_dithered(
    sum_r: &[f32],
    sum_g: &[f32],
    sum_b: &[f32],
    sum_w: &[f32],
    w: i32,
    h: i32,
) -> Vec<i32> {
    let mut out = vec![0i32; (w * h) as usize];
    for y in 0..h as usize {
        let base = y * w as usize;
        for x in 0..w as usize {
            let j = base + x;
            let sw = sum_w[j];
            if sw <= 0.0 {
                out[j] = pack_argb(0, 0, 0);
                continue;
            }
            let dith = (BAYER8[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
            let r = clamp255(((sum_r[j] / sw) as f64 + dith).floor() as i32);
            let g = clamp255(((sum_g[j] / sw) as f64 + dith).floor() as i32);
            let b = clamp255(((sum_b[j] / sw) as f64 + dith).floor() as i32);
            out[j] = pack_argb(r, g, b);
        }
    }
    out
}

fn blend_channel_off(mean: i32, max_val: i32, offset: f32) -> i32 {
    if (max_val as f32) > mean as f32 * METEOR_RATIO + offset {
        mean.max(max_val)
    } else {
        mean
    }
}

/// 覆盖感知一级流星融合 (8 位)。changed_mask 可选累积。
pub fn blend_meteor_cov8(
    px: &mut [i32],
    max_r: &[i32],
    max_g: &[i32],
    max_b: &[i32],
    cov_frac: &[f32],
    changed_mask: Option<&mut [u8]>,
) -> i32 {
    let mut changed_mask = changed_mask;
    let mut changed = 0i32;
    for j in 0..px.len() {
        let off = METEOR_OFFSET
            * (METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac[j]);
        let p = px[j];
        let (r, g, b) = (argb_r(p), argb_g(p), argb_b(p));
        let nr = blend_channel_off(r, max_r[j], off);
        let ng = blend_channel_off(g, max_g[j], off);
        let nb = blend_channel_off(b, max_b[j], off);
        if nr != r || ng != g || nb != b {
            px[j] = pack_argb(nr, ng, nb);
            changed += 1;
            if let Some(m) = changed_mask.as_deref_mut() {
                m[j] = 1;
            }
        }
    }
    changed
}

fn weak_channel(mean: i32, max_val: i32, offset: f32) -> i32 {
    if (max_val as f32) > mean as f32 * WEAK_RATIO + offset {
        mean.max(max_val)
    } else {
        mean
    }
}

/// 二级弱流星融合 (8 位): 低门槛候选 + 连通域线状检验 + 逐通道注入。
pub fn blend_meteor_weak8(
    px: &mut [i32],
    max_r: &[i32],
    max_g: &[i32],
    max_b: &[i32],
    cov_frac: &[f32],
    w: i32,
    h: i32,
    changed_mask: Option<&mut [u8]>,
) -> WeakStats {
    let mut changed_mask = changed_mask;
    let mut st = WeakStats::default();
    let total = (w * h) as usize;
    let mut cand = vec![false; total];
    for j in 0..total {
        let p = px[j];
        let mean_l = 0.299 * argb_r(p) as f32 + 0.587 * argb_g(p) as f32 + 0.114 * argb_b(p) as f32;
        let max_l = 0.299 * max_r[j] as f32 + 0.587 * max_g[j] as f32 + 0.114 * max_b[j] as f32;
        let off = WEAK_OFFSET
            * (METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac[j]);
        if max_l > mean_l * WEAK_RATIO + off {
            cand[j] = true;
            st.candidates += 1;
        }
    }
    if st.candidates == 0 {
        return st;
    }
    let (_labels, comps) = label_components(&cand, w, h);
    for comp in &comps {
        if !weak_component_keep(comp, |j| cov_frac[j as usize] as f64, w) {
            st.rejected_components += 1;
            continue;
        }
        st.kept_components += 1;
        for &jj in comp {
            let j = jj as usize;
            let off = WEAK_OFFSET
                * (METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac[j]);
            let p = px[j];
            let (r, g, b) = (argb_r(p), argb_g(p), argb_b(p));
            let nr = weak_channel(r, max_r[j], off);
            let ng = weak_channel(g, max_g[j], off);
            let nb = weak_channel(b, max_b[j], off);
            if nr != r || ng != g || nb != b {
                px[j] = pack_argb(nr, ng, nb);
                st.kept_pixels += 1;
                if let Some(m) = changed_mask.as_deref_mut() {
                    m[j] = 1;
                }
            }
        }
    }
    st
}

/// 背景专用平滑 (8 位): protect!=0 保持原值。
pub fn smooth_background8(px: &mut [i32], w: i32, h: i32, protect: &[u8]) {
    let total = (w * h) as usize;
    let mut bw = vec![0f32; total];
    for j in 0..total {
        bw[j] = if protect[j] != 0 { 0.0 } else { 1.0 };
    }
    let bw_soft = box_blur(&bw, w, h, 3);
    let mut ch = vec![0f32; total];
    for c in 0..3 {
        let shift = 16 - 8 * c;
        for j in 0..total {
            ch[j] = ((px[j] >> shift) & 0xFF) as f32;
        }
        let blur = gauss_blur12(&median3(&ch, w, h), w, h);
        for j in 0..total {
            let m = bw_soft[j];
            if m <= 0.0 {
                continue;
            }
            let v = ch[j] + m * (blur[j] - ch[j]);
            let nv = clamp255(v.round() as i32);
            let p = px[j];
            px[j] = (p & !(0xFF << shift)) | (nv << shift);
        }
    }
}

/// 掩膜膨胀 (方形结构元, 半径 r)。
pub fn dilate_mask(mask: &[u8], w: i32, h: i32, r: i32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let base = y * w;
        for x in 0..w {
            if mask[base + x] == 0 {
                continue;
            }
            for dy in -r..=r {
                let yy = y as i32 + dy;
                if yy < 0 || yy >= h as i32 {
                    continue;
                }
                let b2 = yy as usize * w;
                for dx in -r..=r {
                    let xx = x as i32 + dx;
                    if xx < 0 || xx >= w as i32 {
                        continue;
                    }
                    out[b2 + xx as usize] = 1;
                }
            }
        }
    }
    out
}

/// 粗网格背景拉平 (8 位)。sky_w: None = 全图 1。返回最大校正量 (灰阶)。
pub fn flatten_background_coarse8(px: &mut [i32], sky_w: Option<&[f32]>, w: i32, h: i32) -> f64 {
    const GX: i32 = 4;
    const GY: i32 = 3;
    let mut cell = [[[0f64; 3]; GX as usize]; GY as usize];
    let mut valid = [[false; GX as usize]; GY as usize];
    let mut hist = [[0i32; 256]; 3];
    for gy in 0..GY {
        let y0 = gy * h / GY;
        let y1 = (gy + 1) * h / GY;
        for gx in 0..GX {
            let x0 = gx * w / GX;
            let x1 = (gx + 1) * w / GX;
            for c in 0..3 {
                hist[c].fill(0);
            }
            let mut cnt = 0i32;
            for y in y0..y1 {
                let base = (y * w) as usize;
                for x in x0..x1 {
                    let j = base + x as usize;
                    if let Some(sw) = sky_w {
                        if sw[j] < 0.5 {
                            continue;
                        }
                    }
                    let p = px[j];
                    hist[0][argb_r(p) as usize] += 1;
                    hist[1][argb_g(p) as usize] += 1;
                    hist[2][argb_b(p) as usize] += 1;
                    cnt += 1;
                }
            }
            if cnt < 100 {
                continue;
            }
            valid[gy as usize][gx as usize] = true;
            for c in 0..3 {
                let target = (0.30 * cnt as f64) as i32;
                let mut acc = 0i32;
                let mut v = 0i32;
                while v < 255 && acc + hist[c][v as usize] <= target {
                    acc += hist[c][v as usize];
                    v += 1;
                }
                cell[gy as usize][gx as usize][c] = v as f64;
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
            return 0.0;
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
    let mut max_corr = 0f64;
    for y in 0..h {
        let fy = clamp_d((y as f64 + 0.5) * GY as f64 / h as f64 - 0.5, 0.0, (GY - 1) as f64);
        let gy0 = fy.floor() as i32;
        let gy1 = (GY - 1).min(gy0 + 1);
        let ty = fy - gy0 as f64;
        let base = (y * w) as usize;
        for x in 0..w {
            let j = base + x as usize;
            let wgt = sky_w.map_or(1.0, |s| s[j]);
            if wgt <= 0.0 {
                continue;
            }
            let fx = clamp_d((x as f64 + 0.5) * GX as f64 / w as f64 - 0.5, 0.0, (GX - 1) as f64);
            let gx0 = fx.floor() as i32;
            let gx1 = (GX - 1).min(gx0 + 1);
            let tx = fx - gx0 as f64;
            let p = px[j];
            let mut np = pack_argb(0, 0, 0);
            for c in 0..3 {
                let s = (sm[gy0 as usize][gx0 as usize][c] * (1.0 - tx)
                    + sm[gy0 as usize][gx1 as usize][c] * tx)
                    * (1.0 - ty)
                    + (sm[gy1 as usize][gx0 as usize][c] * (1.0 - tx)
                        + sm[gy1 as usize][gx1 as usize][c] * tx)
                        * ty;
                let corr = clamp_d(s - refr[c], -15.0, 15.0) * wgt as f64;
                if corr.abs() > max_corr {
                    max_corr = corr.abs();
                }
                let shift = 16 - 8 * c;
                let v = clamp255((((p >> shift) & 0xFF) as f64 - corr).round() as i32);
                np = (np & !(0xFF << shift)) | (v << shift);
            }
            px[j] = np;
        }
    }
    max_corr
}

/// 天空梯度拉平 (8 位, 去光污染)。
pub fn flatten_sky_gradient8(px: &mut [i32], sky_w: &[f32], w: i32, h: i32) {
    let cell = 64i32;
    let gw = (w + cell - 1) / cell;
    let gh = (h + cell - 1) / cell;
    let gc = (gw * gh) as usize;
    let mut sum0 = vec![0f64; gc];
    let mut sum1 = vec![0f64; gc];
    let mut sum2 = vec![0f64; gc];
    let mut wsum = vec![0f64; gc];
    for y in 0..h {
        let gy = y / cell;
        let base = (y * w) as usize;
        for x in 0..w {
            let j = base + x as usize;
            let sw = sky_w[j];
            if sw < 0.5 {
                continue;
            }
            let gi = (gy * gw + x / cell) as usize;
            let p = px[j];
            sum0[gi] += sw as f64 * argb_r(p) as f64;
            sum1[gi] += sw as f64 * argb_g(p) as f64;
            sum2[gi] += sw as f64 * argb_b(p) as f64;
            wsum[gi] += sw as f64;
        }
    }
    let sums: [&Vec<f64>; 3] = [&sum0, &sum1, &sum2];
    let mut cell_idx: Vec<usize> = Vec::new();
    for gi in 0..gc {
        if wsum[gi] > (cell * cell) as f64 * 0.15 {
            cell_idx.push(gi);
        }
    }
    let m = cell_idx.len();
    if m < 8 {
        return;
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
            val[c][i] = sums[c][gi] / wsum[gi];
        }
    }
    let mut plane = [[0f64; 3]; 3];
    let mut base_col = [0f64; 3];
    for c in 0..3 {
        match fit_plane_robust(&cx, &cy, &val[c], &cwgt) {
            Some(p) => plane[c] = p,
            None => return,
        }
        let mut pv: Vec<f64> = (0..m)
            .map(|i| plane[c][0] + plane[c][1] * cx[i] + plane[c][2] * cy[i])
            .collect();
        pv.sort_by(|a, b| a.total_cmp(b));
        base_col[c] = pv[m / 2];
    }
    for y in 0..h {
        let yn = (y as f64 + 0.5) / h as f64 * 2.0 - 1.0;
        let base = (y * w) as usize;
        for x in 0..w {
            let j = base + x as usize;
            let sw = sky_w[j];
            if sw <= 0.001 {
                continue;
            }
            let xn = (x as f64 + 0.5) / w as f64 * 2.0 - 1.0;
            let p = px[j];
            let mut corr = [0f64; 3];
            for c in 0..3 {
                corr[c] = clamp_d(
                    plane[c][0] + plane[c][1] * xn + plane[c][2] * yn - base_col[c],
                    -64.0,
                    64.0,
                );
            }
            let nr = clamp255((argb_r(p) as f64 - sw as f64 * corr[0]).round() as i32);
            let ng = clamp255((argb_g(p) as f64 - sw as f64 * corr[1]).round() as i32);
            let nb = clamp255((argb_b(p) as f64 - sw as f64 * corr[2]).round() as i32);
            px[j] = pack_argb(nr, ng, nb);
        }
    }
}

/// unsharp 锐化 (box 模糊差分), 就地, 钳制 [0,255]。
pub fn unsharp_amt(ch: &mut [f32], w: i32, h: i32, amount: f32) {
    let blur = box_blur(ch, w, h, 2);
    for j in 0..ch.len() {
        let v = ch[j] + amount * (ch[j] - blur[j]);
        ch[j] = if v < 0.0 {
            0.0
        } else if v > 255.0 {
            255.0
        } else {
            v
        };
    }
}

fn enhance_param(px: &mut [i32], w: i32, h: i32, gamma: f32, unsharp_amount: f32, saturation: f32) {
    let n = (w * h) as usize;
    let mut lut = [0i32; 256];
    for i in 0..256 {
        lut[i] = clamp255((255.0 * (i as f64 / 255.0).powf(gamma as f64)).round() as i32);
    }
    let mut r = vec![0f32; n];
    let mut g = vec![0f32; n];
    let mut b = vec![0f32; n];
    for j in 0..n {
        let p = px[j];
        r[j] = lut[argb_r(p) as usize] as f32;
        g[j] = lut[argb_g(p) as usize] as f32;
        b[j] = lut[argb_b(p) as usize] as f32;
    }
    unsharp_amt(&mut r, w, h, unsharp_amount);
    unsharp_amt(&mut g, w, h, unsharp_amount);
    unsharp_amt(&mut b, w, h, unsharp_amount);
    for j in 0..n {
        let lum = 0.299 * r[j] + 0.587 * g[j] + 0.114 * b[j];
        let nr = clamp255((lum + (r[j] - lum) * saturation).round() as i32);
        let ng = clamp255((lum + (g[j] - lum) * saturation).round() as i32);
        let nb = clamp255((lum + (b[j] - lum) * saturation).round() as i32);
        px[j] = pack_argb(nr, ng, nb);
    }
}

/// 强增强 (v1.0 观感): gamma 0.8 -> unsharp 0.5 -> 饱和 1.15。
pub fn enhance8(px: &mut [i32], w: i32, h: i32) {
    enhance_param(px, w, h, 0.8, 0.5, 1.15);
}

/// 自然预设: 背景 pedestal 减色偏 + gamma 0.95 / unsharp 0.3。
pub fn enhance_natural8(px: &mut [i32], w: i32, h: i32) {
    const NAT_TARGET_RG: f64 = 1.03;
    const NAT_TARGET_BG: f64 = 1.21;
    const NAT_BG_SCALE: f64 = 0.72;
    if let Some(bg) = estimate_background(px, w, h) {
        let bg_lum = 0.299 * bg[0] + 0.587 * bg[1] + 0.114 * bg[2];
        let lum_of_ratios = 0.299 * NAT_TARGET_RG + 0.587 + 0.114 * NAT_TARGET_BG;
        let t_g = bg_lum * NAT_BG_SCALE / lum_of_ratios;
        let target = [t_g * NAT_TARGET_RG, t_g, t_g * NAT_TARGET_BG];
        let mut sub = [0f64; 3];
        for c in 0..3 {
            sub[c] = clamp_d(bg[c] - target[c], -12.0, 40.0);
        }
        for j in 0..px.len() {
            let p = px[j];
            let r = clamp255((argb_r(p) as f64 - sub[0]).round() as i32);
            let g = clamp255((argb_g(p) as f64 - sub[1]).round() as i32);
            let b = clamp255((argb_b(p) as f64 - sub[2]).round() as i32);
            px[j] = pack_argb(r, g, b);
        }
    }
    enhance_param(px, w, h, 0.95, 0.30, 1.0);
}

/// 银河增强 (8 位版): 背景层多尺度带通 (固定半径 4/12/36/108) + 细节收缩 + 光晕守卫。
/// gains_override: 修复 #3 用 (强档新增益); None = Java 原增益。
pub fn mw_gains(level: i32, strong_override: Option<[f32; 4]>) -> [f32; 4] {
    if level >= 2 {
        strong_override.unwrap_or([1.10, 1.50, 1.65, 1.40])
    } else {
        [1.10, 1.35, 1.40, 1.25]
    }
}

pub fn enhance_milky_way8(
    px: &mut [i32],
    w: i32,
    h: i32,
    level: i32,
    protect: Option<&[u8]>,
    halo_guard: Option<&[u8]>,
    weight: Option<&[f32]>,
    gains_override: Option<[f32; 4]>,
) {
    if level <= 0 {
        return;
    }
    let total = (w * h) as usize;
    let gains = mw_gains(level, gains_override);
    let sat: f32 = if level >= 2 { 1.12 } else { 1.06 };
    let shrink_t: f32 = if level >= 2 { 1.1 } else { 0.9 };

    let soft = |m: &[u8]| -> Vec<f32> {
        let mut s = vec![0f32; total];
        for j in 0..total {
            s[j] = if m[j] != 0 { 1.0 } else { 0.0 };
        }
        box_blur(&s, w, h, 3)
    };
    let protect_soft = protect.map(&soft);
    let halo_soft = halo_guard.map(&soft);

    let mut bp: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut dt: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for c in 0..3 {
        let shift = 16 - 8 * c;
        let mut ch = vec![0f32; total];
        for j in 0..total {
            ch[j] = ((px[j] >> shift) & 0xFF) as f32;
        }
        let bg = background_layer(&ch, w, h);
        let mut det = vec![0f32; total];
        for j in 0..total {
            det[j] = ch[j] - bg[j];
        }
        let s4 = box_blur(&bg, w, h, 108);
        let s3 = box_blur(&bg, w, h, 36);
        let s2 = box_blur(&bg, w, h, 12);
        let s1 = box_blur(&bg, w, h, 4);
        let mut out = vec![0f32; total];
        for j in 0..total {
            out[j] = s4[j]
                + gains[3] * (s3[j] - s4[j])
                + gains[2] * (s2[j] - s3[j])
                + gains[1] * (s1[j] - s2[j])
                + gains[0] * (bg[j] - s1[j]);
        }
        if let Some(hs) = &halo_soft {
            for j in 0..total {
                let ps = hs[j];
                if ps > 0.0 {
                    out[j] = bg[j] + (1.0 - ps) * (out[j] - bg[j]);
                }
            }
        }
        if let Some(ps) = &protect_soft {
            for j in 0..total {
                let t = shrink_t * (1.0 - ps[j]);
                if t <= 0.0 {
                    continue;
                }
                let d = det[j];
                det[j] = if d.abs() <= t { 0.0 } else { d - d.signum() * t };
            }
        }
        bp[c] = out;
        dt[c] = det;
    }
    for j in 0..total {
        let lum = 0.299 * bp[0][j] + 0.587 * bp[1][j] + 0.114 * bp[2][j];
        for c in 0..3 {
            bp[c][j] = lum + sat * (bp[c][j] - lum);
        }
    }
    for j in 0..total {
        let wgt = weight.map_or(1.0, |s| s[j]);
        if wgt <= 0.0 {
            continue;
        }
        let p = px[j];
        let mut np = pack_argb(0, 0, 0);
        for c in 0..3 {
            let shift = 16 - 8 * c;
            let orig = ((p >> shift) & 0xFF) as f32;
            let v = orig + wgt * (bp[c][j] + dt[c][j] - orig);
            np = (np & !(0xFF << shift)) | (clamp255(v.round() as i32) << shift);
        }
        px[j] = np;
    }
}


#[cfg(test)]
mod v37_mean_dither_tests {
    use super::{assemble_dithered, assemble_mean_dithered};

    #[test]
    fn mean_dither_matches_unit_weight_path() {
        let (w, h) = (19i32, 13i32);
        let n = (w * h) as usize;
        let r: Vec<f32> = (0..n).map(|i| ((i * 37 % 311) as f32) / 1.7).collect();
        let g: Vec<f32> = (0..n).map(|i| ((i * 53 % 277) as f32) / 1.3).collect();
        let b: Vec<f32> = (0..n).map(|i| ((i * 71 % 239) as f32) / 1.1).collect();
        let valid: Vec<f32> = (0..n).map(|i| if i % 7 == 0 { 0.0 } else { 2.5 }).collect();
        let unit: Vec<f32> = valid.iter().map(|&v| if v > 0.0 { 1.0 } else { 0.0 }).collect();
        assert_eq!(
            assemble_mean_dithered(&r, &g, &b, &valid, w, h),
            assemble_dithered(&r, &g, &b, &unit, w, h),
        );
    }

    #[test]
    fn constant_weight_dither_matches_full_weight_plane() {
        let (w, h) = (17i32, 11i32);
        let n = (w * h) as usize;
        let r: Vec<f32> = (0..n).map(|i| (i % 251) as f32 * 0.37).collect();
        let g: Vec<f32> = (0..n).map(|i| (i % 197) as f32 * 0.41).collect();
        let b: Vec<f32> = (0..n).map(|i| (i % 223) as f32 * 0.29).collect();
        let weights = vec![3.0f32; n];
        assert_eq!(
            super::assemble_dithered_const_weight(&r, &g, &b, 3.0, w, h),
            assemble_dithered(&r, &g, &b, &weights, w, h),
        );
    }
}
