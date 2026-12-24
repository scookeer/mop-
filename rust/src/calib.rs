//! 暗场 / 偏置 / 平场校正 (v36.41, 默认关闭)。
//!
//! 做法: 以 `CalibSource` 包住任意 `LinearSource`, 在 `read_band` 输出的
//! 线性平面上做 out = max(0, light − dark) / flat。解码器对每个拜耳点
//! 已先扣黑电平并钳到 0, 暗场主帧用同一解码路径得到, 两边偏置一致。
//!
//! - 暗场主帧: 同曝光暗场帧(或偏置帧)逐像素均值, 全分辨率 f16 存放。
//! - 平场主帧: 平场帧均值, 可再扣偏置主帧; 降到 16×16 粗网格并按通道
//!   均值归一, 双线性取样, 增益夹在 [0.2, 5]。
//! 未启用校正时本模块不参与任何计算, 既有数值完全不变。

use crate::half::{to_float, to_half};
use crate::linear::{LRes, LinearSource};
use std::sync::Arc;

const FLAT_CELL: i32 = 16;
const BAND: i32 = 128;

/// 坏点表: 由暗场 (或偏置) 帧在原始拜耳数据上找出的固定热像素, 传感器坐标,
/// 行优先序号升序。星空帧解码后、去马赛克前用同色邻点中位数修补。
///
/// 旧做法是在去马赛克 + 颜色矩阵之后做减法: 绿通道大量像素被钳到 0, 噪声尺度
/// 估得过小, 上百万像素被当成热点, 整个暗场随即被判无效 (手机 10 位 RAW 实测)。
pub struct Defects {
    pub list: Vec<u32>,
    /// 超阈值像素超过 1%: 说明是噪声/图样而非离散坏点, 不修补。
    pub rejected: bool,
}

pub fn find_defects(paths: &[std::path::PathBuf], w: i32, h: i32) -> LRes<Defects> {
    find_defects_with(paths.len(), w, h, |i| {
        let path = &paths[i];
        let data = std::fs::read(path).map_err(|e| format!("读取第 {} 张失败: {}", i + 1, e))?;
        let p = crate::dng::probe(&data);
        if !p.supported {
            return Err(format!("第 {} 张不是受支持的 RAW DNG", i + 1));
        }
        let bayer = crate::dng::decode_bayer(&data, &p).map_err(|e| e.0)?;
        Ok((p, bayer))
    })
}

/// 坏点检测核心: loader 逐帧给出 (Probe, Bayer 平面), DNG 与相机 RAW
/// 共用同一统计口径 (v67.4.25 校准帧走 camraw 帧源)。
pub fn find_defects_with<F>(count: usize, w: i32, h: i32, mut loader: F) -> LRes<Defects>
where
    F: FnMut(usize) -> LRes<(crate::dng::Probe, Vec<u16>)>,
{
    if count == 0 {
        return Err("校正帧为空".into());
    }
    let (mut sum, mut max) = (Vec::<u32>::new(), Vec::<u16>::new());
    let mut first: Option<crate::dng::Probe> = None;
    crate::progress::begin(count);
    for i in 0..count {
        crate::progress::tick();
        let (p, bayer) = loader(i)?;
        // 坏点表是传感器坐标索引 (y*sensor_w+x), 与 EXIF 方向无关:
        // 暗/偏置帧拍摄方向与亮场不同 (如 M42 暗场竖拍 flip=5、亮场横拍)
        // 时 display 尺寸互换, 但传感器尺寸与 Bayer 索引空间相同, 应放行。
        // 只接受传感器尺寸与亮场显示尺寸同集 {w,h} 的情形; 真正不同
        // 传感器 (尺寸集合不同) 仍拒绝。
        let sensor_matches = (p.width == w && p.height == h) || (p.width == h && p.height == w);
        if !sensor_matches || bayer.len() != (w as usize) * (h as usize) {
            return Err(format!(
                "校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致",
                p.display_width, p.display_height, w, h
            ));
        }
        if i == 0 {
            sum = vec![0; bayer.len()];
            max = vec![0; bayer.len()];
            first = Some(p);
        }
        if bayer.len() != sum.len() {
            return Err("校正帧之间尺寸不一致".into());
        }
        for (j, &v) in bayer.iter().enumerate() {
            sum[j] += v as u32;
            max[j] = max[j].max(v);
        }
        crate::progress::check();
    }
    let p = first.unwrap();
    let n = count as u32;
    // 3 张以上时去掉最大值再平均, 宇宙线等偶发亮点不会进坏点表
    let mean: Vec<f32> = sum
        .iter()
        .zip(&max)
        .map(|(&s, &m)| if n >= 3 { (s - m as u32) as f32 / (n - 1) as f32 } else { s as f32 / n as f32 })
        .collect();
    let (rw, rh) = (p.width as usize, p.height as usize);
    let mut thr = [[0f32; 2]; 2];
    for py in 0..2 {
        for px in 0..2 {
            let mut v: Vec<f32> = (py..rh)
                .step_by(2 * 3)
                .flat_map(|y| (px..rw).step_by(2 * 3).map(move |x| (x, y)))
                .map(|(x, y)| mean[y * rw + x])
                .collect();
            let mid = v.len() / 2;
            let base = *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            let mut dev: Vec<f32> = v.iter().map(|x| (x - base).abs()).collect();
            let mad = *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            let floor = 0.008 * (p.white_level - p.black[py][px]) as f32;
            thr[py][px] = (6.0 * 1.4826 * mad).max(floor);
        }
    }
    let mut list = Vec::new();
    let mut near = Vec::with_capacity(8);
    for y in 0..rh {
        for x in 0..rw {
            // 与同色邻点比较: 大面积辉光 (放大器光) 不算坏点
            near.clear();
            for dy in [-2i64, 0, 2] {
                for dx in [-2i64, 0, 2] {
                    let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                    if (dx, dy) != (0, 0) && xx >= 0 && yy >= 0 && xx < rw as i64 && yy < rh as i64 {
                        near.push(mean[yy as usize * rw + xx as usize]);
                    }
                }
            }
            let v = mean[y * rw + x];
            let t = thr[y & 1][x & 1];
            if near.iter().filter(|&&q| v - q > t).count() * 2 <= near.len() {
                continue;
            }
            list.push((y * rw + x) as u32);
        }
    }
    let rejected = list.len() * 100 > rw * rh;
    Ok(Defects { list, rejected })
}

/// 就地修补一块拜耳数据 (左上角为传感器坐标 (ox, oy), 行宽 stride)。
pub fn repair_defects(bayer: &mut [u16], list: &[u32], sensor_w: i32, ox: i32, oy: i32, stride: i32) {
    let rows = (bayer.len() / stride as usize) as i32;
    let sw = sensor_w as u32;
    let start = list.partition_point(|&i| i < oy as u32 * sw);
    let end = list.partition_point(|&i| i < (oy + rows) as u32 * sw);
    let mut near = Vec::with_capacity(8);
    for &i in &list[start..end] {
        let (x, y) = ((i % sw) as i32 - ox, (i / sw) as i32 - oy);
        if x < 0 || x >= stride {
            continue;
        }
        near.clear();
        for dy in [-2, 0, 2] {
            for dx in [-2, 0, 2] {
                let (xx, yy) = (x + dx, y + dy);
                if (dx, dy) == (0, 0) || xx < 0 || yy < 0 || xx >= stride || yy >= rows {
                    continue;
                }
                let j = (yy + oy) as u32 * sw + (xx + ox) as u32;
                if list[..].binary_search(&j).is_err() {
                    near.push(bayer[(yy * stride + xx) as usize]);
                }
            }
        }
        if !near.is_empty() {
            near.sort_unstable();
            let n = near.len();
            let v = ((near[(n - 1) / 2] as u32 + near[n / 2] as u32 + 1) / 2) as u16;
            bayer[(y * stride + x) as usize] = v;
        }
    }
}

pub struct Calib {
    pub w: i32,
    pub h: i32,
    dark: Option<[Vec<u16>; 3]>,
    flat: Option<FlatGrid>,
}

struct FlatGrid {
    gw: i32,
    gh: i32,
    g: [Vec<f32>; 3],
}

/// 逐像素均值主帧 (三平面 f32)。尺寸与 (w, h) 不符时报错。
pub fn master_mean(src: &mut dyn LinearSource, w: i32, h: i32) -> LRes<[Vec<f32>; 3]> {
    let n = src.count();
    if n <= 0 {
        return Err("校正帧为空".into());
    }
    if src.width() != w || src.height() != h {
        return Err(format!(
            "校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致",
            src.width(),
            src.height(),
            w,
            h
        ));
    }
    let np = (w as usize) * (h as usize);
    let mut sum = [vec![0f32; np], vec![0f32; np], vec![0f32; np]];
    let mut br = vec![0f32; (BAND * w) as usize];
    let mut bg = vec![0f32; (BAND * w) as usize];
    let mut bb = vec![0f32; (BAND * w) as usize];
    crate::progress::begin(n as usize);
    for i in 0..n {
        crate::progress::tick();
        src.begin_frame(i)?;
        let mut y0 = 0;
        while y0 < h {
            let y1 = (y0 + BAND).min(h);
            let cnt = ((y1 - y0) * w) as usize;
            src.read_band(y0, y1, &mut br[..cnt], &mut bg[..cnt], &mut bb[..cnt])?;
            let off = (y0 as usize) * (w as usize);
            for j in 0..cnt {
                sum[0][off + j] += br[j];
                sum[1][off + j] += bg[j];
                sum[2][off + j] += bb[j];
            }
            y0 = y1;
        }
        src.end_frame();
    }
    let inv = 1.0 / n as f32;
    for c in 0..3 {
        for v in sum[c].iter_mut() {
            *v *= inv;
        }
    }
    Ok(sum)
}


/// 鲁棒校正主帧：按小条带读取所有校正帧，对每个像素做 MAD sigma-clipping 后求均值。
///
/// 用于暗场/偏置/平场，抑制偶发宇宙线、热噪声尖峰和瞬时读出异常；持续存在的
/// 固定热像素不会被误删。少于 3 帧时回退到传统均值，避免样本不足导致阈值失真。
/// 按约 32 MiB 目标动态调整条带高度，控制高分辨率 RAW 的峰值内存。
pub fn master_robust_mean(
    src: &mut dyn LinearSource,
    w: i32,
    h: i32,
) -> LRes<[Vec<f32>; 3]> {
    let n = src.count();
    if n < 3 {
        return master_mean(src, w, h);
    }
    if w <= 0 || h <= 0 || src.width() != w || src.height() != h {
        return Err(format!("校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致", src.width(), src.height(), w, h));
    }
    let np = (w as usize).checked_mul(h as usize)
        .ok_or_else(|| "校正帧像素数量溢出".to_string())?;
    let mut out = [vec![0.0f32; np], vec![0.0f32; np], vec![0.0f32; np]];
    // 目标条带缓存约 32 MiB；超大帧数时自动缩窄到单行，避免校正任务挤爆内存。
    let bytes_per_row = (n as usize).checked_mul(w as usize)
        .and_then(|v| v.checked_mul(3))
        .and_then(|v| v.checked_mul(std::mem::size_of::<f32>()))
        .ok_or_else(|| "校正帧条带内存尺寸溢出".to_string())?;
    if bytes_per_row > 64 * 1024 * 1024 {
        return Err("校正帧数量过多，单行鲁棒缓存超过 64 MiB；请分批生成校正主帧".into());
    }
    let rows = ((32 * 1024 * 1024) / bytes_per_row.max(1)).clamp(1, 128) as i32;
    crate::progress::begin(((h + rows - 1) / rows) as usize);
    for y0 in (0..h).step_by(rows as usize) {
        crate::progress::tick();
        let y1 = (y0 + rows).min(h);
        let pixels = ((y1 - y0) as usize) * (w as usize);
        let sample_len = (n as usize).checked_mul(pixels)
            .ok_or_else(|| "校正帧条带缓存尺寸溢出".to_string())?;
        let mut samples = [vec![0.0f32; sample_len], vec![0.0f32; sample_len], vec![0.0f32; sample_len]];
        let mut r = vec![0.0f32; pixels];
        let mut g = vec![0.0f32; pixels];
        let mut b = vec![0.0f32; pixels];
        for frame in 0..n {
            src.begin_band_frame(frame, y0, y1)?;
            let read = src.read_band(y0, y1, &mut r, &mut g, &mut b);
            src.end_frame();
            read?;
            let base = frame as usize * pixels;
            for i in 0..pixels {
                samples[0][base + i] = r[i];
                samples[1][base + i] = g[i];
                samples[2][base + i] = b[i];
            }
        }
        let dst = (y0 as usize) * (w as usize);
        let mut values = Vec::with_capacity(n as usize);
        let mut deviations = Vec::with_capacity(n as usize);
        for c in 0..3 {
            for px in 0..pixels {
                values.clear();
                for frame in 0..n as usize {
                    let v = samples[c][frame * pixels + px];
                    if v.is_finite() { values.push(v); }
                }
                if values.is_empty() {
                    out[c][dst + px] = 0.0;
                    continue;
                }
                let mid = values.len() / 2;
                values.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                let median = values[mid];
                deviations.clear();
                deviations.extend(values.iter().map(|v| (v - median).abs()));
                let dm = deviations.len() / 2;
                deviations.select_nth_unstable_by(dm, |a, b| a.total_cmp(b));
                let sigma = 1.4826 * deviations[dm];
                let limit = (3.5 * sigma).max(median.abs() * 1.0e-6).max(1.0e-7);
                let mut sum = 0.0f64;
                let mut kept = 0usize;
                for frame in 0..n as usize {
                    let v = samples[c][frame * pixels + px];
                    if v.is_finite() && (v - median).abs() <= limit {
                        sum += v as f64;
                        kept += 1;
                    }
                }
                out[c][dst + px] = if kept >= 1 { (sum / kept as f64) as f32 } else { median };
            }
        }
    }
    Ok(out)
}

impl Calib {
    pub fn empty(w: i32, h: i32) -> Calib {
        Calib { w, h, dark: None, flat: None }
    }

    pub fn has_dark(&self) -> bool {
        self.dark.is_some()
    }
    pub fn has_flat(&self) -> bool {
        self.flat.is_some()
    }

    /// 暗场主帧 → 有效暗场 (只扣显著热点)。
    /// 1) 每通道先减去主帧中位数 (基底; 解码器钳 0 带来的钳位偏置不属于暗电流);
    /// 2) 再估主帧的噪声尺度 s = 1.4826·MAD, 只保留高出 4·s 的像素 (热点/强辉光),
    ///    其余置 0。手机 RAW 在相机内已做过热点/固定噪点处理, 暗场主帧里剩下的基本
    ///    是随机噪声, 整块扣除只会把噪声贴回每一帧 (v36.45 实测白颗粒 +26~35%、星点
    ///    少 1/4); 阈值化后没有显著热点时等同不校正。
    /// 返回 (每通道基底, 每通道阈值 4·s, 每通道被保留的像素数); 被保留像素占比 > 0.2% 时整体判无效 (has_dark() = false)。
    pub fn set_dark(&mut self, m: &[Vec<f32>; 3]) -> ([f32; 3], [f32; 3], [usize; 3]) {
        let mut base = [0f32; 3];
        let mut thr = [0f32; 3];
        let mut kept = [0usize; 3];
        let mut out: Vec<Vec<u16>> = Vec::with_capacity(3);
        for c in 0..3 {
            let mut samp: Vec<f32> = m[c].iter().step_by(7).copied().collect();
            let mid = samp.len() / 2;
            samp.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
            base[c] = samp[mid];
            let mut dev: Vec<f32> = samp.iter().map(|&x| (x - base[c]).abs()).collect();
            let dm = dev.len() / 2;
            dev.select_nth_unstable_by(dm, |a, b| a.total_cmp(b));
            let s = 1.4826 * dev[dm];
            thr[c] = 4.0 * s;
            let t = thr[c];
            let mut cnt = 0usize;
            let v: Vec<u16> = m[c]
                .iter()
                .map(|&x| {
                    let e = x - base[c];
                    if e > t && e > 0.0 {
                        cnt += 1;
                        to_half(e)
                    } else {
                        0u16
                    }
                })
                .collect();
            kept[c] = cnt;
            out.push(v);
        }
        let c2 = out.pop().unwrap();
        let c1 = out.pop().unwrap();
        let c0 = out.pop().unwrap();
        // 没有任何显著热点: 等同不校正 (不占内存, 星空帧也继续做热点滤除)
        // 被扣像素占比 > 0.2% 说明主帧里是噪声/图样而非离散热点 (真热点通常 < 0.1%):
        // 整块扣只会把噪声贴回每一帧 (v36.46 实测 5.5% 被扣、星点少 16%), 判为无效, 不扣。
        let total = m[0].len().max(1) as f64;
        let dense = kept.iter().any(|&k| (k as f64) > 0.002 * total);
        self.dark = if kept.iter().sum::<usize>() == 0 || dense { None } else { Some([c0, c1, c2]) };
        (base, thr, kept)
    }

    /// 深空主暗场全量相减 (opt-in, spec dark_subtract=1 / SF_DARK_SUBTRACT=1):
    /// 整幅主帧 (含基底/放大器辉光/暗电流图样) 按 scale 存 f16, apply_band
    /// 逐像素 max(0, light - scale*master) 后再除平场。与 set_dark 的
    /// "只扣显著热点、稠密判无效"语义互斥: 地景/手机 RAW 默认仍走旧语义
    /// (v36.45/46 实测整块扣贴噪声), 深空长曝光暗场图样是真信号才全扣。
    /// 返回每通道主帧中位数 (基底, 供摘要报告)。
    pub fn set_dark_full(&mut self, m: &[Vec<f32>; 3], scale: f32) -> [f32; 3] {
        let mut base = [0f32; 3];
        let mut out: Vec<Vec<u16>> = Vec::with_capacity(3);
        for c in 0..3 {
            let mut samp: Vec<f32> = m[c].iter().step_by(7).copied().filter(|v| v.is_finite()).collect();
            if !samp.is_empty() {
                let mid = samp.len() / 2;
                samp.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                base[c] = samp[mid];
            }
            out.push(m[c].iter().map(|&x| {
                let v = if x.is_finite() { (x * scale).max(0.0) } else { 0.0 };
                to_half(v)
            }).collect());
        }
        let c2 = out.pop().unwrap();
        let c1 = out.pop().unwrap();
        let c0 = out.pop().unwrap();
        self.dark = Some([c0, c1, c2]);
        base
    }

    /// 平场主帧 (可选再扣偏置/暗场主帧) → 归一化粗网格增益。
    pub fn set_flat(&mut self, flat: &[Vec<f32>; 3], bias: Option<&[Vec<f32>; 3]>) {
        let (w, h) = (self.w, self.h);
        if w <= 0 || h <= 0 { self.flat = None; return; }
        let np = match (w as usize).checked_mul(h as usize) { Some(v) => v, None => { self.flat = None; return; } };
        if (0..3).any(|c| flat[c].len() != np || bias.map_or(false, |b| b[c].len() != np)) {
            self.flat = None;
            return;
        }
        let gw = (w + FLAT_CELL - 1) / FLAT_CELL;
        let gh = (h + FLAT_CELL - 1) / FLAT_CELL;
        let mut g = [
            vec![0f32; (gw * gh) as usize],
            vec![0f32; (gw * gh) as usize],
            vec![0f32; (gw * gh) as usize],
        ];
        for c in 0..3 {
            for gy in 0..gh {
                for gx in 0..gw {
                    let (x0, x1) = (gx * FLAT_CELL, ((gx + 1) * FLAT_CELL).min(w));
                    let (y0, y1) = (gy * FLAT_CELL, ((gy + 1) * FLAT_CELL).min(h));
                    let mut s = 0f64;
                    let mut cnt = 0f64;
                    for y in y0..y1 {
                        let row = (y as usize) * (w as usize);
                        for x in x0..x1 {
                            let i = row + x as usize;
                            let mut v = flat[c][i];
                            if let Some(b) = bias { v -= b[c][i]; }
                            if v.is_finite() && v > 0.0 {
                                s += v as f64;
                                cnt += 1.0;
                            }
                        }
                    }
                    g[c][(gy * gw + gx) as usize] = if cnt > 0.0 { (s / cnt) as f32 } else { 1.0 };
                }
            }
            // 按通道均值归一 (取格均值, 对暗角中心偏亮的平场同样成立)
            let valid: Vec<f64> = g[c].iter().filter(|v| v.is_finite() && **v > 0.0).map(|&v| v as f64).collect();
            let mean = if valid.is_empty() { 1.0 } else { valid.iter().sum::<f64>() / valid.len() as f64 };
            let inv = if mean.is_finite() && mean > 1e-9 { 1.0 / mean } else { 1.0 };
            for v in g[c].iter_mut() {
                *v = if v.is_finite() && *v > 0.0 { ((*v as f64) * inv).clamp(0.2, 5.0) as f32 } else { 1.0 };
            }
        }
        self.flat = Some(FlatGrid { gw, gh, g });
    }

    fn flat_gain(&self, c: usize, x: i32, y: i32) -> f32 {
        let f = self.flat.as_ref().unwrap();
        // 格中心对齐的双线性
        let fx = (x as f32 + 0.5) / FLAT_CELL as f32 - 0.5;
        let fy = (y as f32 + 0.5) / FLAT_CELL as f32 - 0.5;
        let x0 = (fx.floor() as i32).clamp(0, f.gw - 1);
        let y0 = (fy.floor() as i32).clamp(0, f.gh - 1);
        let x1 = (x0 + 1).min(f.gw - 1);
        let y1 = (y0 + 1).min(f.gh - 1);
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let at = |gx: i32, gy: i32| f.g[c][(gy * f.gw + gx) as usize];
        let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
        let bot = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
        top * (1.0 - ty) + bot * ty
    }

    /// 原地校正一条带 (行 y0..y1, 每平面 (y1-y0)*w)。
    pub fn apply_band(&self, y0: i32, y1: i32, out: [&mut [f32]; 3]) {
        let w = self.w;
        for (c, plane) in out.into_iter().enumerate() {
            for y in y0..y1 {
                let ro = ((y - y0) * w) as usize;
                let rd = (y as usize) * (w as usize);
                for x in 0..w {
                    let mut v = plane[ro + x as usize];
                    if let Some(d) = &self.dark {
                        v = (v - to_float(d[c][rd + x as usize])).max(0.0);
                    }
                    if self.flat.is_some() {
                        v /= self.flat_gain(c, x, y);
                    }
                    plane[ro + x as usize] = v;
                }
            }
        }
    }
}

/// 校正帧源: 包住任意线性帧源, 输出校正后的平面。
pub struct CalibSource {
    inner: Box<dyn LinearSource>,
    calib: Arc<Calib>,
}

impl CalibSource {
    pub fn new(inner: Box<dyn LinearSource>, calib: Arc<Calib>) -> CalibSource {
        CalibSource { inner, calib }
    }
}

impl LinearSource for CalibSource {
    fn count(&self) -> i32 {
        self.inner.count()
    }
    fn width(&self) -> i32 {
        self.inner.width()
    }
    fn height(&self) -> i32 {
        self.inner.height()
    }
    fn is_raw(&self, index: i32) -> bool {
        self.inner.is_raw(index)
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        self.inner.begin_frame(index)
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        self.inner.begin_band_frame(index, y0, y1)
    }
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()> {
        self.inner.read_band(y0, y1, out_r, out_g, out_b)?;
        let cnt = ((y1 - y0) * self.calib.w) as usize;
        self.calib
            .apply_band(y0, y1, [&mut out_r[..cnt], &mut out_g[..cnt], &mut out_b[..cnt]]);
        Ok(())
    }
    fn end_frame(&mut self) {
        self.inner.end_frame()
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        let inner = self.inner.fork()?;
        Some(Box::new(CalibSource { inner, calib: self.calib.clone() }))
    }
}

/// 把显示方向的主帧三平面旋回传感器方向 (apply_orientation 的逆)。
/// dw/dh 为主帧当前 (display) 尺寸, orientation 为校准帧 EXIF 方向。
pub fn unorient_master(master: [Vec<f32>; 3], dw: i32, dh: i32, orientation: i32) -> [Vec<f32>; 3] {
    if orientation == 1 {
        return master;
    }
    let swap = orientation >= 5;
    let (w, h) = if swap { (dh, dw) } else { (dw, dh) };
    let mut out = [vec![0f32; master[0].len()], vec![0f32; master[1].len()], vec![0f32; master[2].len()]];
    for sy in 0..h {
        for sx in 0..w {
            let (x, y) = match orientation {
                2 => (w - 1 - sx, sy),
                3 => (w - 1 - sx, h - 1 - sy),
                4 => (sx, h - 1 - sy),
                5 => (sy, sx),
                6 => (h - 1 - sy, sx),
                7 => (h - 1 - sy, w - 1 - sx),
                8 => (sy, w - 1 - sx),
                _ => (sx, sy),
            };
            let s = (y * dw + x) as usize;
            let q = (sy * w + sx) as usize;
            for c in 0..3 {
                out[c][q] = master[c][s];
            }
        }
    }
    out
}

/// 把传感器方向的主帧三平面转到指定 EXIF 显示方向 (平面版
/// apply_orientation)。w/h 为传感器尺寸。
pub fn orient_master(master: [Vec<f32>; 3], w: i32, h: i32, orientation: i32) -> [Vec<f32>; 3] {
    if orientation == 1 {
        return master;
    }
    let swap = orientation >= 5;
    let (w2, h2) = if swap { (h, w) } else { (w, h) };
    let mut out = [vec![0f32; master[0].len()], vec![0f32; master[1].len()], vec![0f32; master[2].len()]];
    for y in 0..h2 {
        for x in 0..w2 {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => (x, y),
            };
            let s = (sy * w + sx) as usize;
            let q = (y * w2 + x) as usize;
            for c in 0..3 {
                out[c][q] = master[c][s];
            }
        }
    }
    out
}

/// 校准主帧从校准帧显示方向变换到亮场显示方向: 先旋回传感器
/// 方向, 再按亮场方向转出。双向覆盖 (亮场竖拍+校准横拍、
/// 同尺寸的 180 度/镜像差异都处理), 两方向相同则原样返回。
/// dw/dh 为主帧当前 (校准帧 display) 尺寸。
pub fn reorient_master(
    master: [Vec<f32>; 3],
    dw: i32,
    dh: i32,
    from_orientation: i32,
    to_orientation: i32,
) -> [Vec<f32>; 3] {
    if from_orientation == to_orientation {
        return master;
    }
    let (sw, sh) = if from_orientation >= 5 { (dh, dw) } else { (dw, dh) };
    let sensor = unorient_master(master, dw, dh, from_orientation);
    orient_master(sensor, sw, sh, to_orientation)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 常数平面 + 逐像素偏移的假帧源。
    struct Fake {
        w: i32,
        h: i32,
        n: i32,
        base: f32,
        hot: Option<(i32, i32, f32)>,
        vig: bool,
    }
    impl LinearSource for Fake {
        fn count(&self) -> i32 { self.n }
        fn width(&self) -> i32 { self.w }
        fn height(&self) -> i32 { self.h }
        fn is_raw(&self, _: i32) -> bool { true }
        fn begin_frame(&mut self, _: i32) -> LRes<()> { Ok(()) }
        fn begin_band_frame(&mut self, _: i32, _: i32, _: i32) -> LRes<()> { Ok(()) }
        fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
            for y in y0..y1 {
                for x in 0..self.w {
                    let i = ((y - y0) * self.w + x) as usize;
                    let mut v = self.base;
                    if self.vig {
                        // 中心 1.0, 边缘 0.6 的暗角
                        let dx = (x as f32 - self.w as f32 / 2.0) / (self.w as f32 / 2.0);
                        let dy = (y as f32 - self.h as f32 / 2.0) / (self.h as f32 / 2.0);
                        v *= 1.0 - 0.4 * (dx * dx + dy * dy) / 2.0;
                    }
                    if let Some((hx, hy, hv)) = self.hot {
                        if hx == x && hy == y {
                            v += hv;
                        }
                    }
                    r[i] = v;
                    g[i] = v;
                    b[i] = v;
                }
            }
            Ok(())
        }
        fn end_frame(&mut self) {}
    }

    #[test]
    fn repair_uses_same_color_neighbours_and_region_matches_full() {
        let (w, h) = (16u32, 12u32);
        let full: Vec<u16> = (0..h)
            .flat_map(|y| (0..w).map(move |x| if (x + y) % 2 == 0 { 100 } else { 300 }))
            .collect();
        let list = vec![5 * w + 6, 5 * w + 8];
        let mut a = full.clone();
        for &i in &list {
            a[i as usize] = 1023;
        }
        let mut region: Vec<u16> = (2..10).flat_map(|y| a[(y * w + 3) as usize..(y * w + 13) as usize].to_vec()).collect();
        repair_defects(&mut a, &list, w as i32, 0, 0, w as i32);
        assert_eq!(a, full);
        repair_defects(&mut region, &list, w as i32, 3, 2, 10);
        let want: Vec<u16> = (2..10).flat_map(|y| full[(y * w + 3) as usize..(y * w + 13) as usize].to_vec()).collect();
        assert_eq!(region, want);
    }

    #[test]
    fn defects_accept_orientation_swapped_dark() {
        // M42 实测: 暗场竖拍 (display 互换) 亮场横拍, 传感器同尺寸应放行
        let (w, h) = (64i32, 48i32);
        let mk = |dw: i32, dh: i32| crate::dng::Probe {
            supported: true, reason: None, width: w, height: h, orientation: 8,
            display_width: dw, display_height: dh, compression: 0, bits_per_sample: 14,
            cfa_ch: [[0, 1], [1, 2]], black: [[2048.0; 2]; 2], white_level: 15360.0,
            neutral: [1.0; 3], color_matrix1: [[0.0; 3]; 3], chunks: Vec::new(),
            ljpeg_nf: 0, ljpeg_prec: 0, little_endian: true, lens_note: String::new(),
            gain_maps: Default::default(),
        };
        let frame = |hot: bool| {
            let mut b = vec![2048u16; (w * h) as usize];
            if hot { b[(20 * w + 10) as usize] = 12000; }
            b
        };
        let d = find_defects_with(4, w, h, |_| Ok((mk(h, w), frame(true)))).unwrap();
        assert!(d.list.contains(&((20 * w + 10) as u32)), "{:?}", d.list);
        // 真正不同传感器尺寸仍拒绝
        let bad = find_defects_with(1, w, h, |_| {
            let mut p = mk(32, 24); p.width = 32; p.height = 24;
            Ok((p, vec![2048u16; 32 * 24]))
        });
        assert!(bad.is_err());
    }

    #[test]
    fn reorient_master_matches_apply_orientation_both_ways() {
        // 传感器 4x3; 任意校准方向 -> 任意亮场方向, 与先旋回传感器
        // 再 apply_orientation 的参考结果逐像素等值 (含同尺寸 3->1)。
        let (w, h) = (4i32, 3i32);
        let sensor: Vec<f32> = (0..(w * h)).map(|i| i as f32).collect();
        let planes_of = |rgb: &[f32]| [
            (0..(w * h) as usize).map(|i| rgb[i * 3]).collect::<Vec<_>>(),
            (0..(w * h) as usize).map(|i| rgb[i * 3 + 1]).collect::<Vec<_>>(),
            (0..(w * h) as usize).map(|i| rgb[i * 3 + 2]).collect::<Vec<_>>(),
        ];
        let mut rgb = vec![0f32; (w * h * 3) as usize];
        for i in 0..(w * h) as usize {
            rgb[i * 3] = sensor[i];
            rgb[i * 3 + 1] = sensor[i] + 100.0;
            rgb[i * 3 + 2] = sensor[i] + 200.0;
        }
        for from in 1..=8 {
            let disp = crate::dng::apply_orientation(&rgb, w, h, from);
            let (dw, dh) = if from >= 5 { (h, w) } else { (w, h) };
            for to in 1..=8 {
                let want = planes_of(&crate::dng::apply_orientation(&rgb, w, h, to));
                let got = reorient_master(planes_of(&disp), dw, dh, from, to);
                assert_eq!(got[0], want[0], "from {from} to {to}");
                assert_eq!(got[1], want[1], "from {from} to {to}");
                assert_eq!(got[2], want[2], "from {from} to {to}");
            }
        }
    }

    #[test]
    fn dark_removes_hot_pixel_and_keeps_signal() {
        let (w, h) = (64, 48);
        let mut dark = Fake { w, h, n: 4, base: 0.01, hot: Some((10, 20, 0.5)), vig: false };
        let m = master_mean(&mut dark, w, h).unwrap();
        let mut cal = Calib::empty(w, h);
        cal.set_dark(&m);
        let light = Fake { w, h, n: 1, base: 0.05, hot: Some((10, 20, 0.5)), vig: false };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let (mut r, mut g, mut b) = (vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize]);
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        // 热点被扣掉; 普通像素保持 0.05 (基底 0.01 不扣, 避免过度压低背景)
        assert!((r[(20 * w + 10) as usize] - 0.05).abs() < 2e-3, "{}", r[(20 * w + 10) as usize]);
        assert!((r[0] - 0.05).abs() < 2e-3, "{}", r[0]);
    }

    #[test]
    fn noisy_dark_is_not_subtracted_but_hot_pixel_is() {
        struct Noisy {
            w: i32,
            h: i32,
            n: i32,
            k: u64,
        }
        impl LinearSource for Noisy {
            fn count(&self) -> i32 { self.n }
            fn width(&self) -> i32 { self.w }
            fn height(&self) -> i32 { self.h }
            fn is_raw(&self, _: i32) -> bool { true }
            fn begin_frame(&mut self, i: i32) -> LRes<()> { self.k = i as u64 * 7919 + 13; Ok(()) }
            fn begin_band_frame(&mut self, _: i32, _: i32, _: i32) -> LRes<()> { Ok(()) }
            fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
                for y in y0..y1 {
                    for x in 0..self.w {
                        let i = ((y - y0) * self.w + x) as usize;
                        // 均值 0.01, σ≈0.01 的近似噪声 (12 个均匀数之和)
                        let mut acc = 0f32;
                        for t in 0..12u64 {
                            let mut z = self.k ^ ((y as u64) << 20) ^ ((x as u64) << 3) ^ t.wrapping_mul(0x9E3779B97F4A7C15);
                            z = z.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                            z ^= z >> 29;
                            z = z.wrapping_mul(0xBF58476D1CE4E5B9);
                            acc += ((z >> 40) as f32) / (1u64 << 24) as f32;
                        }
                        let mut v = 0.01 + (acc - 6.0) * 0.01;
                        if x == 20 && y == 20 {
                            v += 0.5;
                        }
                        let v = v.max(0.0);
                        r[i] = v;
                        g[i] = v;
                        b[i] = v;
                    }
                }
                Ok(())
            }
            fn end_frame(&mut self) {}
        }
        let (w, h) = (96, 80);
        let mut d = Noisy { w, h, n: 10, k: 0 };
        let m = master_mean(&mut d, w, h).unwrap();
        let mut cal = Calib::empty(w, h);
        let (_base, _thr, kept) = cal.set_dark(&m);
        // 噪声主帧: 保留像素应极少 (≪ 1%); 热点必在其中
        let total = (w * h) as usize;
        assert!(kept[0] >= 1, "热点未保留");
        assert!(kept[0] * 100 < total, "保留像素过多: {} / {}", kept[0], total);
    }

    #[test]
    fn dark_full_subtracts_base_and_glow_pattern() {
        // 稠密辉光图样: set_dark 判无效, set_dark_full 整幅扣除
        let (w, h) = (100, 100);
        let n = (w * h) as usize;
        let mut m = [vec![0.01f32; n], vec![0.01f32; n], vec![0.01f32; n]];
        for c in 0..3 { for i in 0..n { if i % 20 == 0 { m[c][i] = 0.2; } } }
        let mut cal = Calib::empty(w, h);
        let base = cal.set_dark_full(&m, 1.0);
        assert!(cal.has_dark());
        assert!((base[0] - 0.01).abs() < 1e-6);
        let light = Fake { w, h, n: 1, base: 0.05, hot: Some((0, 0, 0.19)), vig: false };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let (mut r, mut g, mut b) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        // 普通像素 0.05-0.01=0.04; 辉光像素 (0.05+0.19)-0.20=0.04
        assert!((r[1] - 0.04).abs() < 2e-3, "{}", r[1]);
        assert!((r[0] - 0.04).abs() < 2e-3, "{}", r[0]);
        // scale=0.5 只扣一半
        let mut cal2 = Calib::empty(w, h);
        cal2.set_dark_full(&m, 0.5);
        let light2 = Fake { w, h, n: 1, base: 0.05, hot: None, vig: false };
        let mut cs2 = CalibSource::new(Box::new(light2), Arc::new(cal2));
        cs2.begin_frame(0).unwrap();
        cs2.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        assert!((r[1] - 0.045).abs() < 2e-3, "{}", r[1]);
    }

    #[test]
    fn dense_excess_dark_is_rejected() {
        let (w, h) = (100, 100);
        let n = (w * h) as usize;
        // 5% 的像素高出基底很多 (非离散热点): 应判无效
        let mut m = [vec![0.01f32; n], vec![0.01f32; n], vec![0.01f32; n]];
        for c in 0..3 {
            for i in 0..n {
                if i % 20 == 0 {
                    m[c][i] = 0.2;
                }
            }
        }
        let mut cal = Calib::empty(w, h);
        let (_b, _t, kept) = cal.set_dark(&m);
        assert!(kept[0] > 0);
        assert!(!cal.has_dark(), "占比过高应判无效");
    }

    #[test]
    fn flat_divides_out_vignette() {
        let (w, h) = (768, 576);
        let mut flat = Fake { w, h, n: 3, base: 1.0, hot: None, vig: true };
        let fm = master_mean(&mut flat, w, h).unwrap();
        let mut cal = Calib::empty(w, h);
        cal.set_flat(&fm, None);
        let light = Fake { w, h, n: 1, base: 0.2, hot: None, vig: true };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let n = (w * h) as usize;
        let (mut r, mut g, mut b) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        let center = r[((h / 2) * w + w / 2) as usize];
        let corner = r[0];
        let before = 0.6f32; // 角/中心 暗角比 (约)
        assert!((corner / center - 1.0).abs() < 0.04, "校正后角/心={}", corner / center);
        assert!(before < 0.7);
    }

    #[test]
    fn robust_master_rejects_transient_calibration_spike() {
        struct Burst { frame: i32 }
        impl LinearSource for Burst {
            fn count(&self) -> i32 { 5 }
            fn width(&self) -> i32 { 8 }
            fn height(&self) -> i32 { 4 }
            fn is_raw(&self, _: i32) -> bool { true }
            fn begin_frame(&mut self, i: i32) -> LRes<()> { self.frame = i; Ok(()) }
            fn begin_band_frame(&mut self, i: i32, _: i32, _: i32) -> LRes<()> { self.frame = i; Ok(()) }
            fn read_band(&mut self, y0: i32, y1: i32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) -> LRes<()> {
                for y in y0..y1 { for x in 0..8 {
                    let i = ((y-y0)*8+x) as usize;
                    let mut v = 0.02 + self.frame as f32 * 0.0001;
                    if self.frame == 4 && x == 3 && y == 2 { v += 0.8; }
                    r[i]=v; g[i]=v; b[i]=v;
                }}
                Ok(())
            }
            fn end_frame(&mut self) {}
        }
        let mut src = Burst { frame: 0 };
        let m = master_robust_mean(&mut src, 8, 4).unwrap();
        let normal = m[0][0];
        let spike = m[0][2*8+3];
        assert!((normal - 0.0202).abs() < 0.0002, "normal={normal}");
        assert!((spike - normal).abs() < 0.0002, "transient spike leaked: {spike} vs {normal}");
    }

    #[test]
    fn robust_master_falls_back_for_two_frames() {
        let (w, h) = (8, 4);
        let mut src = Fake { w, h, n: 2, base: 0.1, hot: None, vig: false };
        let m = master_robust_mean(&mut src, w, h).unwrap();
        assert!((m[0][0] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn invalid_flat_samples_fall_back_to_neutral_gain() {
        let (w, h) = (32, 24);
        let n = (w * h) as usize;
        let flat = [vec![f32::NAN; n], vec![f32::INFINITY; n], vec![-1.0; n]];
        let mut cal = Calib::empty(w, h);
        cal.set_flat(&flat, None);
        let light = Fake { w, h, n: 1, base: 0.25, hot: None, vig: false };
        let mut cs = CalibSource::new(Box::new(light), Arc::new(cal));
        let mut r = vec![0.0; n]; let mut g = vec![0.0; n]; let mut b = vec![0.0; n];
        cs.begin_frame(0).unwrap();
        cs.read_band(0, h, &mut r, &mut g, &mut b).unwrap();
        assert!(r.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        assert!(g.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        assert!(b.iter().all(|v| (*v - 0.25).abs() < 1e-6));
    }

    #[test]
    fn size_mismatch_is_rejected() {
        let mut d = Fake { w: 10, h: 10, n: 1, base: 0.0, hot: None, vig: false };
        assert!(master_mean(&mut d, 20, 10).is_err());
    }
}
