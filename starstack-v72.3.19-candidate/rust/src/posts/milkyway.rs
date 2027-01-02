//! 银河增强 MW + 膨胀工具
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

/// 银河增强档位增益: 标准档与 Java 完全一致 (观感不变)。
pub const MW_GAINS_STD: [f32; 4] = [1.10, 1.35, 1.40, 1.25];
/// 强档增益 (修复 #3): v3.0 提升值, 由合成 RAW 口径实测标定
/// (凸显 >= +8%, 光晕环带 <= 5%, 背景色比漂移 <= 0.012)。
pub const MW_GAINS_STRONG: [f32; 4] = [1.25, 3.00, 3.30, 2.40]; // 实测调参 (mwprobe): 凸显 +8.51%, 光晕 +3.48%, 色比漂移 0

/// 十字 (曼哈顿 1) 最大膨胀, 边缘钳制。两次调用 = 曼哈顿 2。
pub(crate) fn dilate_cross(src: &[f32], w: i32, h: i32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        let base = y * w;
        for x in 0..w {
            let mut m = src[base + x];
            if x > 0 {
                m = m.max(src[base + x - 1]);
            }
            if x + 1 < w {
                m = m.max(src[base + x + 1]);
            }
            if y > 0 {
                m = m.max(src[base - w + x]);
            }
            if y + 1 < h {
                m = m.max(src[base + w + x]);
            }
            out[base + x] = m;
        }
    }
    out
}

/// 圆形 (欧氏盘) 最大膨胀 (A3: 去方形足迹)。按行偏移 dy 取
/// half=floor(sqrt(r²−dy²)) 的水平滑动最大值再逐行取大;
/// 相同 half 的水平最大值只算一次。
/// 三次盒模糊近似高斯 (v3.1.5 线二 F1)。单次盒宽 d 的方差为
/// (d²−1)/12; 取 n=3 次、宽 wl/wu 混合使总方差 = σ² (经典
/// box-Gaussian 分解, 与 box_blur 同为边缘钳制口径)。
fn gauss_blur_boxes(src: &[f32], w: i32, h: i32, sigma: f64) -> Vec<f32> {
    let n = 3f64;
    let w_ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut wl = w_ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    if wl < 1 {
        wl = 1;
    }
    let wu = wl + 2;
    let m = ((12.0 * sigma * sigma - n * wl as f64 * wl as f64
        - 4.0 * n * wl as f64
        - 3.0 * n)
        / (-4.0 * wl as f64 - 4.0))
        .round()
        .clamp(0.0, 3.0) as i32;
    let mut cur = src.to_vec();
    for i in 0..3 {
        let d = if i < m { wl } else { wu };
        cur = box_blur(&cur, w, h, (d - 1) / 2);
    }
    cur
}

/// 圆盘膨胀 (取最大值; 结果下限为 0, 与旧实现一致)。
/// v67.4.3 提速 (与旧实现**逐位相同**: 最大值运算无舍入, 任何算法只要算的是同一个
/// 最大值就是同一个结果): 横向窗口最大值由"逐像素扫窗口"改为倍增表
/// (T_k[i] = max(T_{k-1}[i], T_{k-1}[i+2^{k-1}]), 窗口 = 两个重叠的 2^k 段),
/// 每像素只需约 log2(窗口) 次比较。窗口外视为 0 (等价于旧版钳位到图内且初值 0)。
pub(crate) fn dilate_disk(src: &[f32], w: i32, h: i32, r: i32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut halves: Vec<i32> = Vec::new();
    for dy in -r..=r {
        let half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
        if !halves.contains(&half) {
            halves.push(half);
        }
    }
    let mut hm = vec![0f32; w * h];
    let mut out = vec![0f32; w * h];
    let maxh = halves.iter().copied().max().unwrap_or(0).max(0) as usize;
    // 倍增表: levels[j][i] = max(P[i .. i+2^j]); 每层长度随 j 缩短, 这里统一按 plen 分配。
    let plen = w + 2 * maxh;
    let kmax = {
        let l = 2 * maxh + 1;
        (usize::BITS - 1 - l.leading_zeros()) as usize
    };
    let mut levels: Vec<Vec<f32>> = (0..=kmax).map(|_| vec![0f32; plen]).collect();
    for &half in &halves {
        let hu = half.max(0) as usize;
        let l = 2 * hu + 1;
        let k = (usize::BITS - 1 - l.leading_zeros()) as usize; // floor(log2 l)
        let tail = l - (1usize << k); // 第二段起点偏移
        for y in 0..h {
            let base = y * w;
            // P: 行两侧各补 hu 个 0; 值 <=0 或 NaN 一律按 0 (旧版 `v > m` 且 m 初值 0)。
            {
                let t0 = &mut levels[0];
                for v in t0[..hu].iter_mut() {
                    *v = 0.0;
                }
                for x in 0..w {
                    let v = src[base + x];
                    t0[hu + x] = if v > 0.0 { v } else { 0.0 };
                }
                for v in t0[hu + w..hu + w + hu].iter_mut() {
                    *v = 0.0;
                }
            }
            let used = w + 2 * hu;
            for j in 1..=k {
                let step = 1usize << (j - 1);
                let (lo, hi) = levels.split_at_mut(j);
                let prev = &lo[j - 1];
                let cur = &mut hi[0];
                let n = used.saturating_sub((1usize << j) - 1);
                for i in 0..n {
                    let (a, b) = (prev[i], prev[i + step]);
                    cur[i] = if b > a { b } else { a };
                }
            }
            let tk = &levels[k];
            for x in 0..w {
                let (a, b) = (tk[x], tk[x + tail]);
                hm[base + x] = if b > a { b } else { a };
            }
        }
        // 保持原有 dy 次序和边缘钳制；同一 half 的结果完全相同。
        for dy in -r..=r {
            let dy_half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
            if dy_half != half {
                continue;
            }
            for y in 0..h {
                let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                let (sb, ob) = (sy * w, y * w);
                for x in 0..w {
                    if hm[sb + x] > out[ob + x] {
                        out[ob + x] = hm[sb + x];
                    }
                }
            }
        }
    }
    out
}

/// 旧实现 (逐像素扫窗口), 仅作位等值对照。
#[cfg(test)]
fn dilate_disk_reference(src: &[f32], w: i32, h: i32, r: i32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut halves: Vec<i32> = Vec::new();
    for dy in -r..=r {
        let half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
        if !halves.contains(&half) {
            halves.push(half);
        }
    }
    // 只保留一个水平最大值工作平面。旧实现把每个唯一 half
    // 都缓存成整幅 Vec，半径 14 时会同时持有多个完整条带副本。
    // 对每个 half 计算一次后，立即应用到所有对应 dy，再复用 hm。
    let mut hm = vec![0f32; w * h];
    let mut out = vec![0f32; w * h];
    for &half in &halves {
        for y in 0..h {
            let base = y * w;
            for x in 0..w {
                let mut m = 0f32;
                let x0 = (x as i32 - half).max(0) as usize;
                let x1 = (x as i32 + half).min(w as i32 - 1) as usize;
                for xx in x0..=x1 {
                    if src[base + xx] > m {
                        m = src[base + xx];
                    }
                }
                hm[base + x] = m;
            }
        }
        // 保持原有 dy 次序和边缘钳制；同一 half 的结果完全相同。
        for dy in -r..=r {
            let dy_half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
            if dy_half != half {
                continue;
            }
            for y in 0..h {
                let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                let (sb, ob) = (sy * w, y * w);
                for x in 0..w {
                    if hm[sb + x] > out[ob + x] {
                        out[ob + x] = hm[sb + x];
                    }
                }
            }
        }
    }
    out
}


#[cfg(test)]
mod dilate_fast_tests {
    use super::*;

    #[test]
    fn dilate_disk_fast_is_bit_identical_to_reference() {
        let mut seed = 4242u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / (1u64 << 31) as f32
        };
        for &(w, h) in &[(1, 1), (3, 2), (11, 40), (97, 31), (260, 90)] {
            // 稀疏亮点 + 少量负值/NaN/零, 覆盖 `v > m` 的各分支
            let src: Vec<f32> = (0..w * h)
                .map(|_| {
                    let v = rnd();
                    if v > 0.97 {
                        v
                    } else if v < 0.01 {
                        f32::NAN
                    } else if v < 0.05 {
                        -v
                    } else {
                        0.0
                    }
                })
                .collect();
            for &r in &[0, 1, 2, 3, 6, 12, 14, 30] {
                let a = dilate_disk(&src, w as i32, h as i32, r);
                let b = dilate_disk_reference(&src, w as i32, h as i32, r);
                for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    assert_eq!(x.to_bits(), y.to_bits(), "w={} h={} r={} idx={}: {} vs {}", w, h, r, i, x, y);
                }
            }
        }
    }
}

/// U8 平面切比雪夫膨胀 (带式, 新平面)。仅作排除区/掩膜扩张用,
/// 方形足迹不印入图像 (排除区内的层值由邻域块填充)。
fn dilate_plane_u8_s(st: &mut BandStore, p_src: i32, d: i32, w: i32, h: i32) -> PRes<i32> {
    let p_out = st.alloc(U8)?;
    const STRIP: i32 = 256;
    for y0 in (0..h).step_by(STRIP as usize) {
        let y1 = (y0 + STRIP).min(h);
        let sy0 = (y0 - d).max(0);
        let sy1 = (y1 + d).min(h);
        let srows = sy1 - sy0;
        let src = band_b(st, p_src, w, sy0, srows)?;
        let rows = y1 - y0;
        let mut out = vec![0u8; (rows * w) as usize];
        for y in y0..y1 {
            let base = ((y - y0) * w) as usize;
            for x in 0..w {
                let mut m = 0u8;
                for yy in (y - d).max(sy0)..=(y + d).min(sy1 - 1) {
                    let rb = ((yy - sy0) * w) as usize;
                    for xx in (x - d).max(0)..=(x + d).min(w - 1) {
                        if src[rb + xx as usize] > m {
                            m = src[rb + xx as usize];
                        }
                    }
                }
                out[base + x as usize] = m;
            }
        }
        st.write_band_b(p_out, y0, &out, rows)?;
    }
    Ok(p_out)
}

pub(crate) fn soft_strip(mask: &[u8], w: i32, rows: i32) -> Vec<f32> {
    let mut s = vec![0f32; (rows * w) as usize];
    for j in 0..s.len() {
        s[j] = if mask[j] != 0 { 1.0 } else { 0.0 };
    }
    box_blur(&s, w, rows, 3)
}

/// v3.1.6 线二 (圆沟, DECOUPLE §5.2 杠杆 1): 方位 (扇区) 中位参照。
/// 对平滑场 s (条带数组, 全局行 = sy0 + 本地行) 在半径 r 的 16 个
/// 方位点双线性采样取中位 (16 点中位 = 排序后第 8/9 值均值), 在步
/// 长 g 的全局锚定粗网格上计算后双线性上采样到输出带 (by0..by0+bh)。
/// 性质: 纯线性斜坡上方位采样关于中心对称、中位 = 中心值 (无偏,
/// 不抬全图缓坡); 只在半径 r 内曲率显著处 (紧致 bump 的下坡侧)
/// 参照高于本地值 — 正是 F2 地板跟不上 s4 斜坡的失效点。网格锚定
/// 全局坐标 ⇒ 与条带划分/线程数无关, 确定性成立。采样越出条带时
/// 坐标钳制 (s 在条带边缘为 r4 截断近似, 只进稳健中位, 不进主值)。
pub(crate) fn sector_median_ref(
    s: &[f32],
    w: i32,
    sh: i32,
    sy0: i32,
    by0: i32,
    bh: i32,
    r: i32,
    g: i32,
) -> Vec<f32> {
    let wu = w as usize;
    let rf = r as f64;
    // 粗网格: 全局坐标 g 的倍数, 覆盖 [0,w) × [by0-g, by0+bh+g]
    let gx0 = 0i32;
    let gx1 = (w - 1) / g * g;
    let gy0 = (by0 / g) * g - g;
    let gy1 = ((by0 + bh - 1) / g) * g + g;
    let ngx = ((gx1 - gx0) / g + 1) as usize;
    let ngy = ((gy1 - gy0) / g + 1) as usize;
    let mut grid = vec![0f32; ngx * ngy];
    let sample = |fx: f64, fy: f64| -> f32 {
        let x = fx.clamp(0.0, (w - 1) as f64);
        let gy = (fy as i32 - sy0).clamp(0, sh - 1) as f64;
        let x0 = x.floor() as usize;
        let y0 = gy.floor() as usize;
        let x1 = (x0 + 1).min(wu - 1);
        let y1 = (y0 + 1).min(sh as usize - 1);
        let tx = (x - x0 as f64) as f32;
        let ty = (gy - y0 as f64) as f32;
        let a = s[y0 * wu + x0];
        let b = s[y0 * wu + x1];
        let c = s[y1 * wu + x0];
        let d = s[y1 * wu + x1];
        (a * (1.0 - tx) + b * tx) * (1.0 - ty) + (c * (1.0 - tx) + d * tx) * ty
    };
    for iy in 0..ngy {
        let gy = (gy0 + (iy as i32) * g) as f64;
        for ix in 0..ngx {
            let gx = (gx0 + (ix as i32) * g) as f64;
            let mut vals = [0f32; 16];
            for k in 0..16 {
                let th = (k as f64) * std::f64::consts::TAU / 16.0;
                vals[k] = sample(gx + rf * th.cos(), gy + rf * th.sin());
            }
            vals.sort_by(|a, b| a.total_cmp(b));
            grid[iy * ngx + ix] = (vals[7] + vals[8]) * 0.5;
        }
    }
    // 双线性上采样到输出带
    let mut out = vec![0f32; (bh * w) as usize];
    for y in 0..bh {
        let gy = (by0 + y) as f64;
        let fy = ((gy - gy0 as f64) / g as f64).clamp(0.0, (ngy - 1) as f64);
        let iy0 = fy.floor() as usize;
        let iy1 = (iy0 + 1).min(ngy - 1);
        let ty = (fy - iy0 as f64) as f32;
        let ob = (y * w) as usize;
        for x in 0..wu {
            let fx = ((x as f64 - gx0 as f64) / g as f64).clamp(0.0, (ngx - 1) as f64);
            let ix0 = fx.floor() as usize;
            let ix1 = (ix0 + 1).min(ngx - 1);
            let tx = (fx - ix0 as f64) as f32;
            let a = grid[iy0 * ngx + ix0];
            let b = grid[iy0 * ngx + ix1];
            let c = grid[iy1 * ngx + ix0];
            let d = grid[iy1 * ngx + ix1];
            out[ob + x] = (a * (1.0 - tx) + b * tx) * (1.0 - ty) + (c * (1.0 - tx) + d * tx) * ty;
        }
    }
    out
}

/// 银河增强 (S 版): 背景层多尺度带通 + 细节收缩 + 光晕守卫, 宏带化。
/// gains 由调用方按档位传入 (标准 = MW_GAINS_STD, 强 = MW_GAINS_STRONG)。
#[allow(clippy::too_many_arguments)]
pub fn enhance_milky_way_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    level: i32,
    gains_in: [f32; 4],
    p_protect: i32,
    p_weight: i32, // -1 = 全图 1
    bg_lum: f64,
    threads: usize, // v3.1.5: 条带并行 worker 数 (1 = 同代码单 worker)
    p_fg: i32, // >=0: 剪影前景因子 (v68.23: 前景不进背景层、权重按 1-fg 渐隐)
) -> PRes<()> {
    if level <= 0 {
        return Ok(());
    }
    // v68.26 扫描旋钮: SF_MW_GAIN_SCALE 缩放带通增益超出 1 的部分,
    // SF_MW_SHRINK_SCALE 缩放细节收缩阈值 (默认 1 = v68.25 口径)。
    let pp = params::PostParams::from_env();
    let gscale = pp.mw.gain_scale.unwrap_or(if level >= 2 { 1.0 } else { 1.5 }).max(0.0); // v68.26 标准档定版
    let mut gains: [f32; 4] = gains_in.map(|g| 1.0 + (g - 1.0) * gscale);
    // 亮小方框试验臂: 仅削弱宽带 gains[2..] (s2-s3/s3-s4), 窄带不动。
    if let Some(ws) = pp.mw.wide_gain_scale {
        for g in gains[2..].iter_mut() { *g = 1.0 + (*g - 1.0) * ws.max(0.0); }
    }
    let sat: f32 = if level >= 2 { 1.12 } else { 1.06 };
    // v68.39 深空档: det 软阈值收缩是 MW 吃纹理带的主项 (v68.37 段
    // dump b1-b4 带通 MAD -20~-40%; 本线消融见 REPORT)。深空档
    // shrink 再乘 SF_DS_TEX_MW_SHRINK (默认 0.25, 即标准档
    // 0.015*bg -> 0.00375*bg); SF_DS_TEX=0/SF_DS_TEX_MW=0 回旧。
    let ds_shrink = if pp.ds.tex_part(params::DsTexPart::Mw) {
        pp.ds.tex_mw_shrink.unwrap_or(if ds_bright() { 0.0 } else { 0.25 }).clamp(0.0, 1.0) as f64
    } else {
        1.0
    };
    let shrink_t: f32 = ((if level >= 2 { 0.075 } else { 0.06 })
        * pp.mw.shrink_scale.unwrap_or(if level >= 2 { 1.0 } else { 0.25 }).max(0.0) as f64 // v68.33 弱星扫描: NGC6 星数 +6~17%, sigma +7~13% (mw=0 星数相近 sigma +19~26%)
        * ds_shrink
        * bg_lum.max(1e-5)) as f32;
    if pp.misc.debug {
        eprintln!(
            "[mw] level={} gains={:?} shrink_t={:.6} bg_lum={:.5} shrink/bg={:.4} ds_tex={}",
            level,
            gains,
            shrink_t,
            bg_lum,
            shrink_t as f64 / bg_lum.max(1e-9),
            ds_tex()
        );
    }
    // rs 按原生尺寸算 (网格尺寸除倍数), 半径再乘倍数保持物理尺度。
    let rs = ((w.min(h) as f64 / grid_scale() as f64) / 1152.0).clamp(1.0, 3.0);
    let r1 = ((gs(4.0 * rs)).round() as i32).max(1);
    let r2 = ((gs(12.0 * rs)).round() as i32).max(2);
    let r3 = ((gs(36.0 * rs)).round() as i32).max(3);
    let r4 = ((gs(108.0 * rs)).round() as i32).max(4);
    // v3.1.5 线二 (M31 圆沟, M31SQ §5 F2): 大尺度盒带通的负瓣在
    // 扩展辉光 bump 外 1.5–2.5 倍半径处压出浅圆沟 (强档近黑增益
    // 放大成可见轮廓)。负瓣钳制: 带通输出不得低于最宽尺度平滑
    // s4 再减 δ (δ = 允许带通输出低于 s4 的额度, 越小钳得越紧)。
    // δ 扫描 (主机 25 帧, 切比雪夫带 min, 门 ≥0.985): 强档
    // δ=0.005 → 0.9737, δ=0.015 → 0.9757, δ=0.030 → 0.9675 —
    // w≈100 带对 δ 不敏感 (0.974–0.976 平台), 残余沟深非钳制
    // 额度所能尽除; 标准档 δ=0.015 时 0.9858 过门、4-fold
    // 3.69px 为各配置最佳。故定版 δ=0.015 × bg_lum (M31SQ
    // 建议区间中值), 强档残余留真机门裁决 (REPORT §27)。
    // SF_NO_F2=1: 诊断关闭 (对照跑用)。SF_F2D: δ 倍率覆盖 (扫描用)。
    let f2_delta: f32 = if !pp.mw.no_f2 {
        let mult: f64 = pp.mw.f2d.unwrap_or(0.015);
        (mult * bg_lum.max(1e-5)) as f32
    } else {
        0.0
    };
    // v3.1.6 线二 (圆沟, DECOUPLE §5): F2 在真机只兑现部分修复 —
    // 方位分解显示残余缺损单侧集中 (w100 带 NE 扇区 0.918–0.929,
    // SW 1.024–1.033): 地板 s4−δ 跟着 s4 的大尺度斜坡 (星系在银河
    // 带边, s4 向 NE 倾斜) 一起低下去, 钳不住斜坡分量。改法: 地板
    // 参照取 max(s4, 同半径方位中位(s4)) — 线性斜坡上方位中位 =
    // 本地值 (无偏), bump 下坡侧参照被同半径其余方位抬起, 地板只
    // 在曲率显著处升。半径随 rs 缩放 (3072×4096 时 112px, 覆盖沟
    // 心 110–135px 带)。SF_NO_SECTFLOOR=1 退回 v3.1.5 的 s4 地板;
    // SF_F2R / SF_SECTG 为主机扫描覆盖 (半径 px / 网格步长)。
    let sect_floor = f2_delta > 0.0 && !pp.mw.no_sectfloor;
    let f2_radius: i32 = pp
        .mw
        .f2_radius
        .unwrap_or_else(|| ((42.0 * rs).round() as i32).max(8));
    let f2_grid: i32 = pp.mw.sect_grid.unwrap_or(8);
    // v3.1.5 线二 F1 试验 (默认关, SF_F1=1 启用): s3/s4 盒核换
    // 高斯核。主机实测 (25 帧): 强档沟深 0.9757→0.9741 无改善,
    // 轮廓 4-fold 反升 (标准 3.69→5.25px, 强档 4.80→5.82px),
    // 故不作默认 — 治沟走 F2 加大 δ 路线 (REPORT §27)。
    // SF_NO_F1=1 亦强制关 (对照跑口径不变)。
    // 亮小方框修复: 亮天空深空组宽带默认高斯核 (盒核方形足迹
    // 是方框台座形状来源); 其余口径不变 (锚点逐字节)。
    let use_f1 = (pp.mw.f1 || ds_bright()) && !pp.mw.no_f1;

    // 背景层三平面 (store 承载)。A1 (v3.1.4): 有 protect 时改用
    // 防漏光层 — 百分位排除 protect 膨胀 6px 邻域, 亮星翼光不进
    // 背景层, 星周 bump 不形成 (SQRING §4 机制 1)。
    // v68.23: 高出地平线的前景剪影 (树冠等) 此前被当作天空结构进
    // 背景层: 8px 块 p40 被树冠压暗、s3/s4 大半径平滑把暗部摊进
    // 周围天空, 带通重建在树冠上方压出大团软黑晕并洗淡冠顶
    // (Small Tree 消融: mw=0 黑晕消失, 其余开关无关)。修法与
    // A1 防漏光同构: 前景 (fg>0.5 膨胀 6px) 从背景层采样排除、
    // 由周围天空填充; 输出权重再按 (1-fg) 渐隐, 前景本体不动。
    let p_fg_excl = if p_fg >= 0 {
        let p_bin = st.alloc(U8)?;
        const FB: i32 = 256;
        for y0 in (0..h).step_by(FB as usize) {
            let rows = FB.min(h - y0);
            let fg = band_f(st, p_fg, w, y0, rows)?;
            let bin: Vec<u8> = fg.iter().map(|&v| if v > 0.5 { 1 } else { 0 }).collect();
            st.write_band_b(p_bin, y0, &bin, rows)?;
        }
        let p_dil = dilate_plane_u8_s(st, p_bin, 6, w, h)?;
        st.free_plane(p_bin);
        p_dil
    } else {
        -1
    };
    let mut p_bg = [0i32; 3];
    // SF_NO_A1=1: 验收 A/B 诊断开关 — 强制走 v3.1.3 的漏光层路径。
    let use_a1 = p_protect >= 0 && !pp.mw.no_a1;
    if use_a1 {
        let p_prot_excl = dilate_plane_u8_s(st, p_protect, 6, w, h)?;
        let p_excl = if p_fg_excl >= 0 {
            // protect 排除 ∪ 前景排除
            let p_or = st.alloc(U8)?;
            const FB: i32 = 256;
            for y0 in (0..h).step_by(FB as usize) {
                let rows = FB.min(h - y0);
                let a = band_b(st, p_prot_excl, w, y0, rows)?;
                let b = band_b(st, p_fg_excl, w, y0, rows)?;
                let or: Vec<u8> = a.iter().zip(b.iter()).map(|(&x, &y)| x | y).collect();
                st.write_band_b(p_or, y0, &or, rows)?;
            }
            st.free_plane(p_prot_excl);
            p_or
        } else {
            p_prot_excl
        };
        for c in 0..3 {
            p_bg[c] = background_layer_sx(st, p_img[c], p_excl, w, h)?;
        }
        st.free_plane(p_excl);
    } else if p_fg_excl >= 0 {
        for c in 0..3 {
            p_bg[c] = background_layer_sx(st, p_img[c], p_fg_excl, w, h)?;
        }
    } else {
        for c in 0..3 {
            p_bg[c] = background_layer_s(st, p_img[c], w, h)?;
        }
    }
    // v3.1.5 线一 (暗角色斑解耦, RUN12/RUN13 定案): A1 单独负责
    // run11 暗角 D1/D4 色斑反升, 机制为 A1 改后的背景层经 det
    // (img − bg) 进入软阈值收缩 — 收缩的逐通道决策被 A1 层在
    // 暗角的块填充/排除偏差带偏。修法: det 基底改用 A1 修改前的
    // 背景层 (background_layer_s 原始百分位层) — 收缩在开阔天空
    // (色斑所在、protect=0) 完整复原 v3.1.3 口径 (run12 关 A1 时
    // det 本就走此层、暗角回落已实证); protect 邻域内 det 基底
    // 按 det_ps 混合回 A1 层 (纯换基底会在亮星晕区整额减掉
    // plain 层的块面 bump 估计: 主机实测地标星 view 阶跃 −5.4%
    // 暗环、201 星 mid 组 R/G 漂移 +0.122 超门 — 混合后星周复原
    // v3.1.4 已证行为)。A1 层另保留防漏光本职 — 喂 bp 带通
    // (bump 不入带通, 方框修复不回退)。SF_NO_DECOUPLE=1 时退回
    // v3.1.4 的耦合口径 (对照跑用)。
    let decouple = use_a1 && !pp.mw.no_decouple;
    // v3.1.6 线一 (色斑 bp 基底解耦, DECOUPLE 定责): v3.1.5 的 det
    // 解耦修错了主项 — 判别实验 (主机机制场, 暗角 s16) 显示 det 路
    // 场 σ 仅 0.18–0.40%, 而 bp 带通路 (输出 out = bp_sat + dt 中
    // 的 bp, 背景层多尺度带通重建) 从未解耦、场 σ 1.25–1.83% (方
    // 差约 95%): Δbg 的 11–32px 抖动带被强档 ×3.0 增益逐通道放
    // 大写进每一像素。修法: bp 基底改用第三层 bg_bp — 以 plain 层
    // 为底、protect 邻域 (圆盘膨胀 14px, 支撑 ≈ 星心 26px, 覆盖
    // SQRING 的 bump 半宽 ~18px) 内按 bp_ps 混合回 A1 层; bp 的四
    // 级平滑、halo 锚点、F2 地板全部改读 bg_bp。开阔天空 bp 基底
    // = plain ⇒ bp 残留场按构造归零; 星周 26px 内仍为 A1 层 ⇒
    // 方框修复作用域不动。det 路的 v3.1.5 解耦保持不变。
    // SF_NO_BP_DECOUPLE=1 退回 v3.1.5 行为 (bp 全额吃 A1 层)。
    let bp_decouple = use_a1 && !pp.mw.no_bp_decouple;
    // 输出域混合构造 (线一第二构造, 验收旋钮): SF_BP_OUTBLEND=1
    // 时 bp 改走「两基底各重建、输出按 bp_ps 混合」— 见带内
    // bp_reconstruct 处的说明。场门首轮数据 (基底混合构造未达
    // ≲0.4%) 后引入, 两构造以场门 + 星周门数据裁决出货默认。
    let bp_outblend = bp_decouple && pp.mw.bp_outblend;
    let mut p_bg_ref = [-1i32; 3];
    if decouple || bp_decouple {
        for c in 0..3 {
            // v68.23: plain 参照层同样排除前景 (只排前景不排星),
            // 否则 det/bp 基底在树冠邻域仍被暗前景带偏。
            p_bg_ref[c] = if p_fg_excl >= 0 {
                background_layer_sx(st, p_img[c], p_fg_excl, w, h)?
            } else {
                background_layer_s(st, p_img[c], w, h)?
            };
        }
    }
    if p_fg_excl >= 0 {
        st.free_plane(p_fg_excl);
    }
    // drizzle 时带高减半 + 线程封顶 2 (晕 r4 已随倍数放大,
    // 条带瞬时内存约 4x; 产物与线程数无关)。
    let band_rows: i32 = if grid_scale() > 1.0 { 64 } else { 128 };
    let threads = if grid_scale() > 1.0 { threads.min(2) } else { threads };
    let m = r4;
    // 单带处理 (v3.1.5: 带间无依赖 — 只读 bg/protect/weight 平面
    // 与本带 img 行、只写本带 img 行, 故可条带并行; 同代码路径
    // 单 worker 即串行语义, 逐像素运算顺序不变)。
    let band_fn = |st: &BandStore, by0: i32| -> PRes<()> {
        let by1 = (by0 + band_rows).min(h);
        let bh = by1 - by0;
        let bn = (bh * w) as usize;
        let sy0 = (by0 - m).max(0);
        let sy1 = (by1 + m).min(h);
        let sh = sy1 - sy0;
        // 软掩膜 (halo 3 已含在 sy 范围内, r4 >= 3)
        let prot_band = band_b(st, p_protect, w, sy0, sh)?;
        let protect_soft = soft_strip(&prot_band, w, sh);
        // v3 强档: halo 掩膜做膨胀, 把星点 6-12px 环带的背景层增益
        // 压回去 (光晕口径), 银河大尺度结构 (远离亮星) 不受影响;
        // 标准档保持 v2.0.2 行为不变。v3.1.4 A3: 膨胀改圆形盘。
        let halo_soft: Option<Vec<f32>> = if level >= 2 {
            // A3 (v3.1.4): 圆形膨胀, 去方形守卫足迹 (SQRING §4 机制 3)
            // v36.31: 6 → 12 px。强档 ×3 增益会把亮星翼光放大成黄色光晕 (真机 55113),
            // 6 px 的守卫环盖不住翼光; 外扩到 12 px (SF_HALO_D 可覆盖, 诊断用)。
            let hd: i32 = pp.mw.halo_d.unwrap_or(12);
            Some(dilate_disk(&protect_soft, w, sh, hd))
        } else {
            None
        };
        // 线一 (b): det 基底的混合权重。强档直接借用 halo_soft，
        // 标准档才单独计算 6px 膨胀；避免复制整条带的 halo 缓冲区。
        let det_plain = decouple && pp.mw.det_plain;
        let det_ps: Option<Vec<f32>> = if decouple && !det_plain && level < 2 {
            Some(dilate_disk(&protect_soft, w, sh, 6))
        } else {
            None // 强档复用 halo_soft；plain 诊断按零权重处理
        };
        // 线一 (v3.1.6): bp 基底的混合权重 — protect 邻域圆盘膨胀
        // 14px (支撑 ≈ 星心 26px), 覆盖 SQRING 测得的翼光 bump 半
        // 宽 ~18px 并留羽化余量; det 的 det_ps (6px) 不动。
        // 诊断旋钮 (仅验收用, 不进 spec): SF_BP_PLAIN=1 强制 bp
        // 基底全 plain (ps≡0, 判别残留场是否经 bp 混合/平滑扩散
        // 进入); SF_BP_DILATE=<px> 覆盖膨胀半径。
        let bp_plain = bp_decouple && pp.mw.bp_plain;
        let bp_ps: Option<Vec<f32>> = if bp_decouple && !bp_plain {
            let d = pp.mw.bp_dilate.unwrap_or(14);
            Some(dilate_disk(&protect_soft, w, sh, d))
        } else {
            None // 诊断全 plain 或未启用解耦时，按 0 权重处理
        };
        let mut bp: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut dt: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            let bg = band_f(st, p_bg[c], w, sy0, sh)?;
            // 线一 (v3.1.6): bp 基底第三层 bg_bp — plain 层为底、
            // protect 邻域 (bp_ps) 内混合回 A1 层; 四级平滑 / halo
            // 锚点 / F2 地板全部改读 bg_bp。plain 带与 det 解耦共用
            // 一次读带 (bg_det 即同一带)。未启用 bp 解耦时 bgb = bg
            // (A1 层, v3.1.5 行为)。
            let bg_plain = if decouple || bp_decouple {
                band_f(st, p_bg_ref[c], w, sy0, sh)?
            } else {
                Vec::new()
            };
            // bp 单基底重建闭包 (v3.1.6 线一重构): 给定基底带 →
            // 四级平滑 + 带通重建 + halo 锚定 + F2/扇区地板 → 输出
            // 带。算式与 v3.1.5 单路逐字相同 (等值门验证)。
            let bp_reconstruct = |base: &[f32]| -> Vec<f32> {
                // 线二 F1: 大尺度两级 (s3/s4) 换高斯核 (三次盒近
                // 似, 方差与原盒核匹配 σ²=(r²+r)/3): 盒核硬边在扩
                // 展辉光 bump 外形成平台状负瓣 (圆沟), 高斯核无硬
                // 边、负瓣平滑变浅。SF_NO_F1=1 时退回盒核。
                // 亮小方框修复: 宽带 s3/s4 的基底先钳到 bg_lum*cap。
                // 银河带背景层 ~1-2.5x bg 不受影响, 亮星云核心
                // (>>cap) 不再经 r108/r324 盒模糊摊成方形台座;
                // s1/s2/base 本地项不动, 核心纹理保留。
                // SF_MW_WIDE_CAP<=0 回旧口径。
                // 亮天空深空组强钳 (1.2x bg, M42 方框残余台阶量测), 其余温和钳 (4x, 锚点逐字节不变)。
                let wide_cap = pp.mw.wide_cap.unwrap_or(if ds_bright() { 1.2 } else if ds_tex() { 4.0 } else { 0.0 });
                let base_wide: Vec<f32> = if wide_cap > 0.0 {
                    let cap = (bg_lum.max(1e-5) * wide_cap as f64) as f32;
                    base.iter().map(|&v| v.min(cap)).collect()
                } else {
                    base.to_vec()
                };
                let s4 = if use_f1 {
                    gauss_blur_boxes(&base_wide, w, sh, ((r4 * r4 + r4) as f64 / 3.0).sqrt())
                } else {
                    box_blur(&base_wide, w, sh, r4)
                };
                let s3 = if use_f1 {
                    gauss_blur_boxes(&base_wide, w, sh, ((r3 * r3 + r3) as f64 / 3.0).sqrt())
                } else {
                    box_blur(&base_wide, w, sh, r3)
                };
                let s2 = box_blur(base, w, sh, r2);
                let s1 = box_blur(base, w, sh, r1);
                // 线二 (v3.1.6): 扇区中位地板参照 (本通道 s4 的
                // 同半径方位中位, 输出带尺寸); 关时为空。
                let sect_ref: Vec<f32> = if sect_floor {
                    sector_median_ref(&s4, w, sh, sy0, by0, bh, f2_radius, f2_grid)
                } else {
                    Vec::new()
                };
                let mut bpo = vec![0f32; bn];
                for y in by0..by1 {
                    let sb = ((y - sy0) * w) as usize;
                    let lb = ((y - by0) * w) as usize;
                    for x in 0..w as usize {
                        let sj = sb + x;
                        let lj = lb + x;
                        let mut out = s4[sj]
                            + gains[3] * (s3[sj] - s4[sj])
                            + gains[2] * (s2[sj] - s3[sj])
                            + gains[1] * (s1[sj] - s2[sj])
                            + gains[0] * (base[sj] - s1[sj]);
                        let ps = halo_soft.as_deref().map_or(protect_soft[sj], |v| v[sj]);
                        if ps > 0.0 {
                            out = base[sj] + (1.0 - ps) * (out - base[sj]);
                        }
                        // 线二 F2: 负瓣钳制 (halo 混合后最终下限)。
                        // v3.1.6: 地板参照 = max(s4, 同半径方位中位
                        // (s4)); SF_NO_SECTFLOOR 时退回 s4 地板。
                        if f2_delta > 0.0 {
                            let fb = if sect_floor {
                                s4[sj].max(sect_ref[lj])
                            } else {
                                s4[sj]
                            };
                            let floor = fb - f2_delta;
                            if out < floor {
                                out = floor;
                            }
                        }
                        bpo[lj] = out;
                    }
                }
                bpo
            };
            let bpo = if bp_outblend {
                // 输出域混合 (线一第二构造): plain/A1 两基底各重
                // 建一次, 输出按 bp_ps 混合。开阔天空 (ps=0) =
                // plain 重建按构造恒等 — 基底混合构造下 ps·Δbg
                // 经 s3/s4 大半径平滑扩散的耦合在此不存在; 星周
                // (ps→1) = A1 重建, 方框修复作用域不动。
                let bp_p = bp_reconstruct(&bg_plain);
                let bp_a = bp_reconstruct(&bg);
                let mut v = vec![0f32; bn];
                for y in by0..by1 {
                    let sb = ((y - sy0) * w) as usize;
                    let lb = ((y - by0) * w) as usize;
                    for x in 0..w as usize {
                        let ps = bp_ps.as_deref().map_or(0.0, |v| v[sb + x]);
                        v[lb + x] = bp_p[lb + x] * (1.0 - ps) + bp_a[lb + x] * ps;
                    }
                }
                v
            } else if bp_decouple {
                // 基底第三层 (线一首构造): plain 为底、protect
                // 邻域 (bp_ps) 内混合回 A1 层作基底。
                let sn = (sh * w) as usize;
                let mut bgb = vec![0f32; sn];
                for j in 0..sn {
                    let ps = bp_ps.as_deref().map_or(0.0, |v| v[j]);
                    bgb[j] = bg_plain[j] * (1.0 - ps) + bg[j] * ps;
                }
                bp_reconstruct(&bgb)
            } else {
                bp_reconstruct(&bg)
            };
            bp[c] = bpo;
            // det: 与 bp 独立的同带计算 (原与 bp 同循环, 拆分不
            // 改算术)。线一: 解耦时 det 基底换 A1 修改前层。
            let bg_det: &[f32] = if decouple { &bg_plain } else { &bg };
            let img = band_f(st, p_img[c], w, by0, bh)?;
            let mut dto = vec![0f32; bn];
            for y in by0..by1 {
                let sb = ((y - sy0) * w) as usize;
                let lb = ((y - by0) * w) as usize;
                for x in 0..w as usize {
                    let sj = sb + x;
                    let lj = lb + x;
                    // 线一 (b): protect 邻域内 det 基底回到 A1 层,
                    // 开阔天空用 A1 修改前层 (det_ps 混合, 见带头)。
                    let det_base = if decouple {
                        let ps = if det_plain {
                            0.0
                        } else {
                            det_ps.as_deref().map_or_else(
                                || halo_soft.as_deref().map_or(protect_soft[sj], |v| v[sj]),
                                |v| v[sj],
                            )
                        };
                        bg_det[sj] * (1.0 - ps) + bg[sj] * ps
                    } else {
                        bg[sj]
                    };
                    let mut det = img[lj] - det_base;
                    let t = shrink_t * (1.0 - protect_soft[sj]);
                    if t > 0.0 {
                        det = if det.abs() <= t { 0.0 } else { det - det.signum() * t };
                    }
                    dto[lj] = det;
                }
            }
            dt[c] = dto;
        }
        for j in 0..bn {
            let lum = 0.299 * bp[0][j] + 0.587 * bp[1][j] + 0.114 * bp[2][j];
            for c in 0..3 {
                bp[c][j] = lum + sat * (bp[c][j] - lum);
            }
        }
        let mf = pp.mw.floor.unwrap_or(0.6);
        let wgt_band = if p_weight >= 0 {
            band_f(st, p_weight, w, by0, bh)?
        } else {
            Vec::new()
        };
        let fg_band = if p_fg >= 0 {
            band_f(st, p_fg, w, by0, bh)?
        } else {
            Vec::new()
        };
        for c in 0..3 {
            let mut img = band_f(st, p_img[c], w, by0, bh)?;
            let mut dirty = false;
            for j in 0..bn {
                let mut wgt = if p_weight >= 0 { wgt_band[j] } else { 1.0 };
                if p_fg >= 0 {
                    wgt *= 1.0 - fg_band[j].clamp(0.0, 1.0);
                }
                if wgt <= 0.0 {
                    continue;
                }
                let mut nv = img[j] + wgt * (bp[c][j] + dt[c][j] - img[j]);
                // v68.33 黑芯月牙: 亮星翼部 bp (protect 排除层带通)
                // 远低于 det 基底 (plain 层含星翼 bump), dt 负大,
                // 输出被扣穿为负 (M45 星旁 R 线性 -0.0053, 显示
                // R=0 黑月牙; mw=0 消融消失, chroma0 仍在)。
                // MW 输出不得低于原值的 60% (0.25 实测仍映射近黑):
                // 星翼不再扣穿。SF_MW_FLOOR=0 关。
                if mf > 0.0 && img[j] > 0.0 {
                    nv = nv.max(img[j] * mf);
                }
                img[j] = nv;
                dirty = true;
            }
            if dirty {
                st.write_band_f(p_img[c], by0, &img, bh)?;
            }
        }
        Ok(())
    };
    let n_bands = (h + band_rows - 1) / band_rows;
    let st_ref: &BandStore = st;
    if threads > 1 && n_bands > 1 {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let errs: std::sync::Mutex<Vec<(usize, String)>> = std::sync::Mutex::new(Vec::new());
        let band_fn = &band_fn;
        let errs_ref = &errs;
        let next_ref = &next;
        std::thread::scope(|sc| {
            for _ in 0..threads.min(n_bands as usize) {
                sc.spawn(move || loop {
                    let b = next_ref.fetch_add(1, Ordering::Relaxed);
                    if b >= n_bands as usize {
                        break;
                    }
                    if let Err(e) = band_fn(st_ref, (b as i32) * band_rows) {
                        errs_ref.lock().unwrap_or_else(|e| e.into_inner()).push((b, e));
                    }
                });
            }
        });
        let mut errs = errs.into_inner().unwrap_or_else(|e| e.into_inner());
        if !errs.is_empty() {
            errs.sort_by_key(|(b, _)| *b);
            return Err(errs.remove(0).1);
        }
    } else {
        for b in 0..n_bands {
            band_fn(st_ref, b * band_rows)?;
        }
    }
    for c in 0..3 {
        st.free_plane(p_bg[c]);
        if p_bg_ref[c] >= 0 {
            st.free_plane(p_bg_ref[c]);
        }
    }
    Ok(())
}

