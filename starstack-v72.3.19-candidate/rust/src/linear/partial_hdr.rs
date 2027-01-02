//! 第三梯队第 12 项 MVP: 部分冻结 (水面/云选区) + HDR 包围曝光合成。
//!
//! 部分冻结: 选区权重平面 (0..1, 参考帧坐标) 复用涂抹蒙版平面
//! (MaskPaint 旧网格非零格 / 像素级 |alpha|, 双线性羽化) 或归一化矩形
//! (partial_rect, smoothstep 羽化)。模式:
//!   0 平均   = 现行行为 (选区忽略, 产物逐字节不变);
//!   1 冻参考 = 非参考帧在选区内累积权重 ×(1-sel), 选区取参考帧
//!              (水面纹理/云形保形; 噪声为单帧量级, 与地面冻结同理);
//!   2 中值   = 累积后在选区内以对齐坐标逐像素时序中值 (真中值,
//!              逐通道独立) 按 sel 羽化混入均值平面 (流动云/鬼影
//!              消除; 运动纹理同样被中值抹平, 三角取舍见评估报告)。
//! 两种模式下非参考帧都不再向流星 max 平面注入选区内像素, 免得
//! 融合阶段把鬼影/云重新注入。静态坐标第二累积 (水面多帧平均
//! 降噪保纹理) 不在本 MVP 内。
//!
//! HDR 包围: 开关默认关。开启时强制曝光匹配 (未饱和星积分增益,
//! 钳制放宽到 ±4EV), 累积权重逐像素乘饱和感知因子:
//!   w_hdr = max(sat_ramp(raw_max), FLOOR) / gain
//! raw_max 为增益归一化前的最大通道值 (线性域满量程 ≈1):
//! sat_ramp 在 0.85 以下为 1、0.985 以上为 0 (smoothstep), 即长曝
//! 帧削顶样本被剔除/降权、高光由短曝帧提供; 1/gain 为散粒噪声
//! 近似的最优权重 (短曝归一化后噪声被 gain 放大, 阴影端自动让
//! 给长曝帧)。FLOOR 保证全帧削顶像素不出现 sum_w=0 黑洞 (退化
//! 为平台值平均)。Pass B σ 裁剪同乘该因子, 包围帧不再被当离群
//! 值裁掉。参考帧应为中间曝光 (增益以参考帧为 1)。
//!
//! 检查点: journal 平面槽位已满 (16/16), 本 MVP 不扩槽位升版;
//! 部分冻结/HDR 开启时在 stack_aligned 层禁用检查点并在摘要明示
//! (中断后从头算), 默认口径完全不受影响。

use super::*;

pub const PARTIAL_AVG: i32 = 0;
pub const PARTIAL_FREEZE: i32 = 1;
pub const PARTIAL_MEDIAN: i32 = 2;

/// 饱和斜坡下限/上限 (线性域, 满量程 ≈1; env 可覆盖供标定)。
pub fn hdr_sat_lo() -> f32 {
    std::env::var("SF_HDR_SAT_LO").ok().and_then(|v| v.parse().ok())
        .filter(|v: &f32| v.is_finite() && *v > 0.0 && *v < 1.0).unwrap_or(0.85)
}
pub fn hdr_sat_hi() -> f32 {
    std::env::var("SF_HDR_SAT_HI").ok().and_then(|v| v.parse().ok())
        .filter(|v: &f32| v.is_finite() && *v > 0.0 && *v <= 1.0).unwrap_or(0.985)
}

/// 全帧削顶时的权重地板 (相对未削顶样本): 只防黑洞, 不抢高光。
/// env SF_HDR_SAT_FLOOR 可覆盖供标定消融 (默认不变)。
pub const HDR_SAT_FLOOR: f32 = 0.002;
pub fn hdr_sat_floor() -> f32 {
    std::env::var("SF_HDR_SAT_FLOOR").ok().and_then(|v| v.parse().ok())
        .filter(|v: &f32| v.is_finite() && *v >= 0.0 && *v < 0.1).unwrap_or(HDR_SAT_FLOOR)
}
/// 地板权重口径 (env SF_HDR_SAT_FLOOR_MODE 标定消融):
/// 0=旧 max(ramp,floor)/gain; 1=ramp/gain+floor*min(gain,4)² (默认);
/// 2=max(ramp/gain, floor*gain)。
pub fn hdr_sat_floor_mode() -> i32 {
    std::env::var("SF_HDR_SAT_FLOOR_MODE").ok().and_then(|v| v.parse().ok())
        .filter(|v: &i32| (0..=2).contains(v)).unwrap_or(1)
}

/// 累积端 HDR 饱和权重是否启用: 仅包围真生效时。requested 但
/// effective=0 (no_bracket, 含短曝帧对齐跳过后无包围) 时必须关,
/// 否则同曝光削顶样本仍被降权、max 平面仍挡削顶样本, 产物与
/// hdr=0 不逐字节一致 (FarmDrill 实测 changed 7.19%)。
pub fn hdr_accum_enabled(requested: bool, effective: bool) -> bool {
    requested && effective
}

/// 饱和感知因子: raw_max <= lo → 1, >= hi → 0, 之间 smoothstep。
pub fn hdr_sat_ramp(raw_max: f32, lo: f32, hi: f32) -> f32 {
    if !raw_max.is_finite() {
        return 0.0;
    }
    if raw_max <= lo {
        return 1.0;
    }
    if raw_max >= hi || hi <= lo {
        return 0.0;
    }
    let t = (raw_max - lo) / (hi - lo);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// HDR 逐样本权重因子 (乘在既有累积权重上)。
/// `norm_rgb` 为增益+偏移归一化后的样本, raw 由 (v-off)/gain 还原。
pub fn hdr_weight(norm_rgb: [f32; 3], gain: f32, off: [f32; 3], lo: f32, hi: f32, floor: f32, floor_mode: i32) -> f32 {
    let g = if gain.is_finite() && gain > 0.0 { gain } else { 1.0 };
    let raw_max = ((norm_rgb[0] - off[0]) / g)
        .max((norm_rgb[1] - off[1]) / g)
        .max((norm_rgb[2] - off[2]) / g);
    let ramp = hdr_sat_ramp(raw_max, lo, hi);
    // 全削顶时样本是下界: 最短曝的归一化平台值最接近真值, 地板
    // 权重须偏向短曝 (gain 大)。旧 max(ramp,floor)/gain 反让长曝
    // 平台 (归一化 0.25) 主导, core 双峰欠恢复 (离线模拟 p25
    // 0.20→0.92, RMSE 1.29→0.50); min(gain,4) 钳制防宽包围
    // 短曝地板权重压过其未削顶权重。阴影 ramp=1 时地板项占比
    // <=3.2% (gain<=4), 散粒最优权重基本不变。
    match floor_mode {
        0 => ramp.max(floor) / g,
        2 => (ramp / g).max(floor * g),
        _ => ramp / g + floor * g.min(4.0) * g.min(4.0),
    }
}

/// HDR 时样本是否可进流星 max 平面 (削顶样本不注入平台值)。
pub fn hdr_max_ok(norm_rgb: [f32; 3], gain: f32, off: [f32; 3], lo: f32, hi: f32) -> bool {
    let g = if gain.is_finite() && gain > 0.0 { gain } else { 1.0 };
    let raw_max = ((norm_rgb[0] - off[0]) / g)
        .max((norm_rgb[1] - off[1]) / g)
        .max((norm_rgb[2] - off[2]) / g);
    hdr_sat_ramp(raw_max, lo, hi) > 0.0
}

/// 归一化矩形选区在像素 (x,y) 的权重 (边缘 smoothstep 羽化,
/// 羽化宽 = 短边 1.5%, 至少 2px)。
pub fn partial_rect_weight(rect: [f32; 4], x: i32, y: i32, w: i32, h: i32) -> f32 {
    let (x0, y0, x1, y1) = (rect[0].min(rect[2]), rect[1].min(rect[3]),
                            rect[0].max(rect[2]), rect[1].max(rect[3]));
    let fx = (x as f32 + 0.5) / w as f32;
    let fy = (y as f32 + 0.5) / h as f32;
    let feather = (0.015 * (w.min(h) as f32)).max(2.0);
    let dx = ((fx - x0) * w as f32).min((x1 - fx) * w as f32);
    let dy = ((fy - y0) * h as f32).min((y1 - fy) * h as f32);
    let d = dx.min(dy) / feather + 0.5;
    let t = d.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 涂抹选区带: 复用 MaskPaint 同一平面 (旧网格非零格 / 像素级
/// |alpha|), 与天空/地景覆盖层同一采样几何。部分冻结选区与手动
/// 蒙版共用一份涂抹文件, 格式由 partial_mask_format 决定。
pub fn partial_paint_band(p: &crate::skymask::MaskPaint, y0: i32, w: i32, h: i32, rows: i32) -> Vec<f32> {
    p.selection_band(y0, w, h, rows)
}

/// 建选区权重平面 (F32)。无选区来源或选区为空返回 -1。
/// 优先 partial_mask (涂抹), 其次 partial_rect。
pub(super) fn build_partial_plane(
    store: &mut BandStore,
    opt: &LinOptions,
    w: i32,
    h: i32,
) -> LRes<i32> {
    if opt.partial_mode == PARTIAL_AVG {
        return Ok(-1);
    }
    let paint = opt.partial_mask.as_deref().filter(|p| p.fits(w, h) && p.any_painted());
    if paint.is_none() && opt.partial_rect.is_none() {
        return Ok(-1);
    }
    let plane = store.alloc(F32)?;
    let mut any = false;
    for y0 in (0..h).step_by(256) {
        let rows = 256.min(h - y0);
        let band = if let Some(p) = paint {
            partial_paint_band(p, y0, w, h, rows)
        } else {
            let rect = opt.partial_rect.unwrap();
            let mut b = vec![0f32; (rows * w) as usize];
            for ly in 0..rows {
                for x in 0..w {
                    b[(ly * w + x) as usize] = partial_rect_weight(rect, x, y0 + ly, w, h);
                }
            }
            b
        };
        if band.iter().any(|&v| v > 0.001) {
            any = true;
        }
        store.write_band_f(plane, y0, &band, rows)?;
    }
    if !any {
        store.free_plane(plane);
        return Ok(-1);
    }
    Ok(plane)
}

/// 中值模式: 累积后逐带收集各帧对齐样本, 选区内逐像素逐通道
/// 时序中值按 sel 混入均值平面。选区是用户显式覆盖, 故不吃
/// gate/剪影门控 (云区在天空 gate=1 本无影响; 地面选区中值即
/// 对齐坐标中值, 水面保纹理应选冻参考)。HDR 开启时削顶样本
/// 不进中值 (斜坡为 0 者剔除)。
/// 内存: 样本暂存按带高自适应封顶约 24MB/worker, worker ≤2。
pub(super) fn median_blend_pass(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    acc: &LAccum,
    opt: &LinOptions,
    p_partial: i32,
    w: i32,
    h: i32,
) -> LRes<()> {
    if p_partial < 0 || acc.plans.is_empty() {
        return Ok(());
    }
    let plans = &acc.plans;
    let n_plans = plans.len();
    let (p_mean_r, p_mean_g, p_mean_b) = (acc.p_mean_r, acc.p_mean_g, acc.p_mean_b);
    let kernel = opt.interp_kernel;
    let hdr = opt.hdr_bracket;
    let (sat_lo, sat_hi) = (hdr_sat_lo(), hdr_sat_hi());
    // 带高: 暂存 = rows*w*n_plans*3*f32 ≤ 24MB
    let rows_per_band = ((24usize << 20) / ((w as usize).max(1) * n_plans.max(1) * 12))
        .clamp(1, 64) as i32;
    let bands: Vec<(i32, i32)> = (0..h).step_by(rows_per_band as usize)
        .map(|y0| (y0, (y0 + rows_per_band).min(h))).collect();
    let st_ref: &BandStore = store;
    let job = |bi: usize, s: &mut dyn LinearSource| -> LRes<f64> {
        let (y0, y1) = bands[bi];
        let rows = y1 - y0;
        let bn = (rows * w) as usize;
        let sel = posts::band_f(st_ref, p_partial, w, y0, rows)?;
        if sel.iter().all(|&v| v <= 0.001) {
            return Ok(0.0);
        }
        // samples[j * n_plans * 3 + pi * 3 + c], NaN = 无效/剔除
        let mut samples = vec![f32::NAN; bn * n_plans * 3];
        for (pi, plan) in plans.iter().enumerate() {
            if plan.tf.is_none() {
                s.begin_band_frame(plan.index, y0, y1)?;
                let r = (|| -> LRes<()> {
                    let mut s_r = vec![0f32; bn];
                    let mut s_g = vec![0f32; bn];
                    let mut s_b = vec![0f32; bn];
                    let mut s_valid = vec![0u8; bn];
                    s.read_band_with_mask(y0, y1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                    for j in 0..bn {
                        if sel[j] <= 0.001 || s_valid[j] == 0 {
                            continue;
                        }
                        if hdr && hdr_sat_ramp(s_r[j].max(s_g[j]).max(s_b[j]), sat_lo, sat_hi) <= 0.0 {
                            continue;
                        }
                        let base = (j * n_plans + pi) * 3;
                        samples[base] = s_r[j];
                        samples[base + 1] = s_g[j];
                        samples[base + 2] = s_b[j];
                    }
                    Ok(())
                })();
                s.end_frame();
                r?;
            } else {
                let tf = plan.tf.as_ref().unwrap();
                let (sy0, sy1) = source_range(tf, w, h, y0, y1);
                s.begin_band_frame(plan.index, sy0, sy1)?;
                let r = (|| -> LRes<()> {
                    let sn = ((sy1 - sy0) * w) as usize;
                    let mut s_r = vec![0f32; sn];
                    let mut s_g = vec![0f32; sn];
                    let mut s_b = vec![0f32; sn];
                    let mut s_valid = vec![0u8; sn];
                    s.read_band_with_mask(sy0, sy1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                    let mut wr = warp_band_sub_f_kernel(kernel, &s_r, Some(&s_g), Some(&s_b), sy0, w, h, tf, FEATHER_PX, y0, y1);
                    let valid_f: Vec<f32> = s_valid.iter().map(|&v| if v != 0 { 1.0 } else { 0.0 }).collect();
                    let warped_valid = warp_band_sub_f(&valid_f, None, None, sy0, w, h, tf, FEATHER_PX, y0, y1);
                    if plan.gain != 1.0 {
                        for v in wr.r.iter_mut() { *v *= plan.gain; }
                        if let Some(gp) = wr.g.as_mut() { for v in gp.iter_mut() { *v *= plan.gain; } }
                        if let Some(bp) = wr.b.as_mut() { for v in bp.iter_mut() { *v *= plan.gain; } }
                    }
                    if plan.off != [0.0f32; 3] {
                        for v in wr.r.iter_mut() { *v += plan.off[0]; }
                        if let Some(gp) = wr.g.as_mut() { for v in gp.iter_mut() { *v += plan.off[1]; } }
                        if let Some(bp) = wr.b.as_mut() { for v in bp.iter_mut() { *v += plan.off[2]; } }
                    }
                    let wr_g = wr.g.as_ref().unwrap();
                    let wr_b = wr.b.as_ref().unwrap();
                    for j in 0..bn {
                        if sel[j] <= 0.001 || warped_valid.r[j] < 0.999 {
                            continue;
                        }
                        let (rv, gv, bv) = (wr.r[j], wr_g[j], wr_b[j]);
                        if !rv.is_finite() || !gv.is_finite() || !bv.is_finite() {
                            continue;
                        }
                        if hdr {
                            let g = if plan.gain.is_finite() && plan.gain > 0.0 { plan.gain } else { 1.0 };
                            let raw_max = ((rv - plan.off[0]) / g)
                                .max((gv - plan.off[1]) / g)
                                .max((bv - plan.off[2]) / g);
                            if hdr_sat_ramp(raw_max, sat_lo, sat_hi) <= 0.0 {
                                continue;
                            }
                        }
                        let base = (j * n_plans + pi) * 3;
                        samples[base] = rv;
                        samples[base + 1] = gv;
                        samples[base + 2] = bv;
                    }
                    Ok(())
                })();
                s.end_frame();
                r?;
            }
        }
        let mut m_r = posts::band_f(st_ref, p_mean_r, w, y0, rows)?;
        let mut m_g = posts::band_f(st_ref, p_mean_g, w, y0, rows)?;
        let mut m_b = posts::band_f(st_ref, p_mean_b, w, y0, rows)?;
        let mut col: Vec<f32> = Vec::with_capacity(n_plans);
        for j in 0..bn {
            let s = sel[j];
            if s <= 0.001 {
                continue;
            }
            for c in 0..3 {
                col.clear();
                for pi in 0..n_plans {
                    let v = samples[(j * n_plans + pi) * 3 + c];
                    if v.is_finite() {
                        col.push(v);
                    }
                }
                if col.is_empty() {
                    continue;
                }
                col.sort_by(|a, b| a.total_cmp(b));
                let med = if col.len() % 2 == 1 {
                    col[col.len() / 2]
                } else {
                    0.5 * (col[col.len() / 2 - 1] + col[col.len() / 2])
                };
                let m = match c {
                    0 => &mut m_r[j],
                    1 => &mut m_g[j],
                    _ => &mut m_b[j],
                };
                *m = *m * (1.0 - s) + med * s;
            }
        }
        st_ref.write_band_f(p_mean_r, y0, &m_r, rows)?;
        st_ref.write_band_f(p_mean_g, y0, &m_g, rows)?;
        st_ref.write_band_f(p_mean_b, y0, &m_b, rows)?;
        crate::progress::tick();
        Ok(0.0)
    };
    crate::progress::begin(bands.len());
    let threads = par_threads_sigma(opt, w).min(2);
    par_for_each_src(bands.len(), threads, &*src, &job)?;
    Ok(())
}


/// v68.33 地面时序约简 (纯函数): cnt>=7 截尾均值 (两端各截
/// max(1,cnt/5), 抗风吹/灯光/轨迹离群且噪声接近均值), 否则中值。
/// 输入为已排序有限样本。
pub fn temporal_reduce_sorted(sorted: &[f32]) -> f32 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n >= 7 {
        let trim = (n / 5).max(1);
        let core = &sorted[trim..n - trim];
        core.iter().sum::<f32>() / core.len() as f32
    } else if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    }
}

/// v68.33 冻结地面多帧时序合成: 有效帧在**未对齐** (相机) 坐标
/// 逐像素截尾均值/中值, 只算蒙版地面+过渡带 (mask<0.999)。
/// 旧 ground_denoise 为检测相位全帧无归一化平均 (含未对齐帧、
/// 关并行检测、默认关), 冻结地面实际是参考帧单帧噪声 (审计:
/// SmallTree 地面 sigma 2.20 vs Sequator 1.25, 紫盐椒满幅)。
/// 本通路: 只用对齐成功帧, 乘曝光增益归一 (不加天空背景偏移,
/// 地面亮度以参考帧为准), 离群截尾。相机位移/三脚架碰撞时
/// 地面会鬼影 (与旧不对齐平均同风险), 可关 ground_denoise 回
/// 参考帧冻结。返回三平面或 None (帧数<3)。
pub(super) fn ground_temporal_planes(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    plans: &[LPlan],
    p_mask: i32,
    w: i32,
    h: i32,
    opt: &LinOptions,
) -> LRes<Option<[i32; 3]>> {
    if plans.len() < 3 {
        return Ok(None);
    }
    let n_plans = plans.len();
    let planes = [store.alloc_zeroed(F32)?, store.alloc_zeroed(F32)?, store.alloc_zeroed(F32)?];
    // 样本暂存封顶约 24MB/worker, worker <=3 (与 median_blend 同口径)
    let rows_per_band = ((24usize << 20) / ((w as usize).max(1) * n_plans * 12)).clamp(1, 128) as i32;
    let bands: Vec<(i32, i32)> = (0..h)
        .step_by(rows_per_band as usize)
        .map(|y0| (y0, (y0 + rows_per_band).min(h)))
        .collect();
    let st_ref: &BandStore = store;
    let job = |bi: usize, s: &mut dyn LinearSource| -> LRes<f64> {
        let (y0, y1) = bands[bi];
        let rows = y1 - y0;
        let bn = (rows * w) as usize;
        let mask = posts::band_f(st_ref, p_mask, w, y0, rows)?;
        if mask.iter().all(|&v| v >= 0.999) {
            return Ok(0.0);
        }
        let mut samples = vec![f32::NAN; bn * n_plans * 3];
        for (pi, plan) in plans.iter().enumerate() {
            s.begin_band_frame(plan.index, y0, y1)?;
            let r = (|| -> LRes<()> {
                let mut s_r = vec![0f32; bn];
                let mut s_g = vec![0f32; bn];
                let mut s_b = vec![0f32; bn];
                let mut s_valid = vec![0u8; bn];
                s.read_band_with_mask(y0, y1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                let gain = if plan.gain.is_finite() && plan.gain > 0.0 { plan.gain } else { 1.0 };
                for j in 0..bn {
                    if mask[j] >= 0.999 || s_valid[j] == 0 {
                        continue;
                    }
                    let base = (j * n_plans + pi) * 3;
                    samples[base] = s_r[j] * gain;
                    samples[base + 1] = s_g[j] * gain;
                    samples[base + 2] = s_b[j] * gain;
                }
                Ok(())
            })();
            s.end_frame();
            r?;
        }
        let mut out: [Vec<f32>; 3] = [vec![0f32; bn], vec![0f32; bn], vec![0f32; bn]];
        // 小样本栈上插入排序, 避免逐像素 Vec 分配/通用排序开销;
        // 顺序统计量与 temporal_reduce_sorted 逐值一致。
        let mut col = [0f32; 128];
        for j in 0..bn {
            if mask[j] >= 0.999 {
                continue;
            }
            for c in 0..3 {
                let mut cnt = 0usize;
                for pi in 0..n_plans {
                    let v = samples[(j * n_plans + pi) * 3 + c];
                    if v.is_finite() && cnt < col.len() {
                        col[cnt] = v;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    continue;
                }
                if n_plans > col.len() {
                    // 超长序列 (>128 帧): 退回通用排序全样本
                    let mut all: Vec<f32> = (0..n_plans)
                        .map(|pi| samples[(j * n_plans + pi) * 3 + c])
                        .filter(|v| v.is_finite())
                        .collect();
                    all.sort_by(|a, b| a.total_cmp(b));
                    out[c][j] = temporal_reduce_sorted(&all);
                    continue;
                }
                for i in 1..cnt {
                    let v = col[i];
                    let mut k = i;
                    while k > 0 && col[k - 1] > v {
                        col[k] = col[k - 1];
                        k -= 1;
                    }
                    col[k] = v;
                }
                out[c][j] = temporal_reduce_sorted(&col[..cnt]);
            }
        }
        // v68.33 地面近黑去紫: 时序平均后随机盐椒退去, 近黑前景
        // 系统性 R/B>G 色比显形为紫色斑块 (SmallTree 地面紫像素
        // 11%->32%)。低亮度地面色度向 G 收缩 (k=0.55, 显示域原型
        // 紫像素 ->3.9%, sigma 不升), 亮地面 (灯光/雪) 渐隐不
        // 动。SF_GROUND_CHROMA=1 关。
        let gk = std::env::var("SF_GROUND_CHROMA")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.55)
            .clamp(0.0, 1.0);
        if gk < 1.0 {
            for j in 0..bn {
                if mask[j] >= 0.999 {
                    continue;
                }
                // 阈值须覆盖 NEF 地面线性亮度 (显示 ~37 对应线性
                // 可达 0.05+); 旧 0.01/0.04 渐隐带落在地面噪声
                // 区间, 逐像素 k 跳变反而放大纹理 (sigma 1.07->
                // 1.27, 紫像素不降; NEF 地面线性 lum 可达 0.3+) 。
                // 地面段固定 k, 仅削顶级高光渐隐。
                let lum = 0.299 * out[0][j] + 0.587 * out[1][j] + 0.114 * out[2][j];
                let fade = ((lum - 2.0) / 2.0).clamp(0.0, 1.0);
                let k = gk + (1.0 - gk) * fade;
                if k < 1.0 {
                    out[0][j] = out[1][j] + (out[0][j] - out[1][j]) * k;
                    out[2][j] = out[1][j] + (out[2][j] - out[1][j]) * k;
                }
            }
        }
        for c in 0..3 {
            st_ref.write_band_f(planes[c], y0, &out[c], rows)?;
        }
        crate::progress::tick();
        Ok(0.0)
    };
    crate::progress::begin(bands.len());
    let threads = par_threads_sigma(opt, w).min(3);
    par_for_each_src(bands.len(), threads, &*src, &job)?;
    Ok(Some(planes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sat_ramp_endpoints_and_monotonic() {
        assert_eq!(hdr_sat_ramp(0.5, 0.85, 0.985), 1.0);
        assert_eq!(hdr_sat_ramp(0.85, 0.85, 0.985), 1.0);
        assert_eq!(hdr_sat_ramp(0.985, 0.85, 0.985), 0.0);
        assert_eq!(hdr_sat_ramp(1.0, 0.85, 0.985), 0.0);
        let mid = hdr_sat_ramp(0.9175, 0.85, 0.985);
        assert!((mid - 0.5).abs() < 1e-6, "mid={mid}");
        assert_eq!(hdr_sat_ramp(f32::NAN, 0.85, 0.985), 0.0);
    }

    #[test]
    fn hdr_weight_prefers_long_in_shadow_short_in_highlight() {
        // 同一辐亮度 0.02: 长曝 gain=0.25 (raw 0.08), 短曝 gain=4 (raw 0.005)
        let long = hdr_weight([0.02; 3], 0.25, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1);
        let short = hdr_weight([0.02; 3], 4.0, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1);
        assert!((long / short - 14.18).abs() < 0.05, "{long} {short}");
        // 高光辐亮度 3.0: 长曝 raw=12 削顶 → 地板权重; 短曝 raw=0.75 未削
        let long_h = hdr_weight([3.0; 3], 0.25, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1);
        let short_h = hdr_weight([3.0; 3], 4.0, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1);
        assert!(short_h > long_h * 20.0, "{long_h} {short_h}");
        assert!(long_h > 0.0, "全削顶地板防黑洞");
        // 参考帧 gain=1 削顶: 地板
        assert_eq!(hdr_weight([1.0; 3], 1.0, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1), HDR_SAT_FLOOR);
        // 全削顶: 短曝 (gain=4, 平台归一化 4) 地板权重须远大于
        // 长曝 (gain=0.25, 平台 0.25), 否则高光被长曝平台拉垮。
        let clip_short = hdr_weight([4.0; 3], 4.0, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1);
        let clip_long = hdr_weight([0.25; 3], 0.25, [0.0; 3], 0.85, 0.985, HDR_SAT_FLOOR, 1);
        assert!(clip_short > clip_long * 100.0, "{clip_short} {clip_long}");
    }

    #[test]
    fn hdr_accum_only_when_effective() {
        assert!(!hdr_accum_enabled(false, false));
        assert!(!hdr_accum_enabled(true, false), "no_bracket 须逐字节回 hdr=0 累积口径");
        assert!(hdr_accum_enabled(true, true));
        assert!(!hdr_accum_enabled(false, true));
    }

    #[test]
    fn temporal_reduce_trimmed_mean_and_median() {
        // 9 样本含两端离群 (轨迹/热像素): 截 1 后均值
        let v = [0.0f32, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 100.0];
        assert_eq!(temporal_reduce_sorted(&v), 1.0);
        // 少样本走中值
        assert_eq!(temporal_reduce_sorted(&[1.0, 2.0, 9.0]), 2.0);
        assert_eq!(temporal_reduce_sorted(&[1.0, 3.0]), 2.0);
        assert_eq!(temporal_reduce_sorted(&[]), 0.0);
    }

    #[test]
    fn rect_weight_inside_outside_feather() {
        let rect = [0.25, 0.25, 0.75, 0.75];
        assert_eq!(partial_rect_weight(rect, 50, 50, 100, 100), 1.0);
        assert_eq!(partial_rect_weight(rect, 0, 0, 100, 100), 0.0);
        let edge = partial_rect_weight(rect, 25, 50, 100, 100);
        assert!(edge > 0.0 && edge < 1.0, "edge={edge}");
        // 反序角点等价
        assert_eq!(partial_rect_weight([0.75, 0.75, 0.25, 0.25], 50, 50, 100, 100), 1.0);
    }

    #[test]
    fn paint_band_selection_bilinear() {
        let p = crate::skymask::MaskPaint { w: 4, h: 1, cells: vec![2, 0, 0, 1], format: 1, weight: 1.0 };
        let band = partial_paint_band(&p, 0, 40, 1, 1);
        assert_eq!(band[0], 1.0);
        assert_eq!(band[20], 0.0);
        assert_eq!(band[39], 1.0);
    }
}
