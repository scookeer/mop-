//! PostProcessS 的 Rust 移植: 在 BandStore 的 FP32 平面上做带式后处理。
//! 数学逐式对照 Java 版; 与 Java 的差异仅在平面用 FP32 原生存储
//! (Java 为 FP16 均值平面 + FP32 max 平面), 舍入差异 ~5e-4 相对量级。

use crate::detector::Star;
use crate::post::*;
use crate::store::{BandStore, SRes, F32, U8, U32};

pub type PRes<T> = SRes<T>;

/// v68.45 drizzle 网格倍数 (1.0 = 原生, 默认): 深空后期空间半径
/// 按此缩放保持物理尺度 (grain/mf 门/purity/MW/chroma/unsharp/
/// chroma_smooth/背景估计格)。LC 半径 (256) 不缩放: 条带晕内存
/// 随半径×宽放大, 2× 时物理半径减半为已知取舍 (见 drizzle
/// REPORT)。stack() 入口无条件设置, 关时恒 1.0 逐字节不变
/// (乘 1.0 浮点精确, gsi 取整精确)。
static GRID_SCALE: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0f32.to_bits());
pub fn set_grid_scale(s: f32) {
    GRID_SCALE.store(
        if s.is_finite() && s > 1.0 { s } else { 1.0 }.to_bits(),
        std::sync::atomic::Ordering::Relaxed,
    );
}
pub fn grid_scale() -> f32 {
    f32::from_bits(GRID_SCALE.load(std::sync::atomic::Ordering::Relaxed))
}
#[inline]
fn gs(v: f64) -> f64 {
    v * grid_scale() as f64
}
#[inline]
fn gsi(v: i32) -> i32 {
    (v as f32 * grid_scale()).round() as i32
}
/// σ1.2 高斯的网格缩放版 (scale=1 走原 gauss_blur12 逐字节)。
fn gauss12_scaled(src: &[f32], w: i32, h: i32) -> Vec<f32> {
    let s = grid_scale();
    if s == 1.0 {
        gauss_blur12(src, w, h)
    } else {
        gauss_blur_sigma(src, w, h, 1.2 * s as f64)
    }
}

pub fn band_f(st: &BandStore, id: i32, w: i32, y0: i32, rows: i32) -> PRes<Vec<f32>> {
    let mut buf = vec![0f32; (rows * w) as usize];
    st.read_band_f(id, y0, &mut buf, rows)?;
    Ok(buf)
}

pub fn band_b(st: &BandStore, id: i32, w: i32, y0: i32, rows: i32) -> PRes<Vec<u8>> {
    let mut buf = vec![0u8; (rows * w) as usize];
    st.read_band_b(id, y0, &mut buf, rows)?;
    Ok(buf)
}

pub fn band_h(st: &BandStore, id: i32, w: i32, y0: i32, rows: i32) -> PRes<Vec<u16>> {
    let mut buf = vec![0u16; (rows * w) as usize];
    st.read_band_h(id, y0, &mut buf, rows)?;
    Ok(buf)
}

pub fn band_i(st: &BandStore, id: i32, w: i32, y0: i32, rows: i32) -> PRes<Vec<i32>> {
    let mut buf = vec![0i32; (rows * w) as usize];
    st.read_band_i(id, y0, &mut buf, rows)?;
    Ok(buf)
}

fn luma_band(
    st: &mut BandStore,
    planes: [i32; 3],
    w: i32,
    y0: i32,
    rows: i32,
) -> PRes<Vec<f32>> {
    let r = band_f(st, planes[0], w, y0, rows)?;
    let g = band_f(st, planes[1], w, y0, rows)?;
    let b = band_f(st, planes[2], w, y0, rows)?;
    let mut out = vec![0f32; r.len()];
    for j in 0..out.len() {
        out[j] = 0.299 * r[j] + 0.587 * g[j] + 0.114 * b[j];
    }
    Ok(out)
}

/// estimateBackgroundS: 64px 格逐通道中位 -> 格中位 (读带口径与 Java 同)。
pub fn estimate_background_s(
    st: &mut BandStore,
    planes: [i32; 3],
    w: i32,
    h: i32,
) -> PRes<Option<[f64; 3]>> {
    let cell = gsi(64);
    let gw = w / cell;
    let gh = h / cell;
    if gw < 2 || gh < 2 {
        return Ok(None);
    }
    let mut cells: Vec<[f64; 3]> = Vec::new();
    let mut vals = vec![0f32; (cell * cell) as usize];
    for gy in 0..gh {
        let y0 = gy * cell;
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, planes[c], w, y0, cell)?;
        }
        for gx in 0..gw {
            let mut cell_med = [0f64; 3];
            for c in 0..3 {
                let mut k = 0usize;
                for y in 0..cell as usize {
                    let base = y * w as usize + (gx * cell) as usize;
                    for x in 0..cell as usize {
                        vals[k] = bands[c][base + x];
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
        return Ok(None);
    }
    let mut out = [0f64; 3];
    for c in 0..3 {
        let mut v: Vec<f64> = cells.iter().map(|e| e[c]).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        out[c] = v[v.len() / 2];
    }
    Ok(Some(out))
}

/// v68.37 深空背景扣除的噪声门: 64px 格内亮度横向差分 MAD
/// (sigma = 1.4826*median|diff|/sqrt2, 步长 2 抽样) 的格中位,
/// 除以背景亮度 = 相对噪声。亮天空组 (M42 rel~0.0013) 与暗天空
/// 组 (M45 rel~0.080) 差 60 倍, 是扣除量自适应的判别量:
/// 扣除 k 倍背景等效背景处显示斜率放大 1/(1-k), 颗粒同步放大,
/// 相对噪声大的组必须 k=0 (M45 颗粒已达用户判定上限)。
pub fn estimate_rel_noise_s(
    st: &mut BandStore,
    planes: [i32; 3],
    w: i32,
    h: i32,
    bg_lum: f64,
) -> PRes<Option<f64>> {
    if !(bg_lum > 0.0) || w < 128 || h < 64 {
        return Ok(None);
    }
    let cell = gsi(64);
    let gw = w / cell;
    let gh = h / cell;
    let mut cell_sig: Vec<f64> = Vec::with_capacity((gw * gh) as usize);
    let mut diffs: Vec<f32> = Vec::with_capacity(32 * 32);
    for gy in 0..gh {
        let y0 = gy * cell;
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, planes[c], w, y0, cell)?;
        }
        let lum = |j: usize| -> f64 {
            0.299 * bands[0][j] as f64 + 0.587 * bands[1][j] as f64 + 0.114 * bands[2][j] as f64
        };
        for gx in 0..gw {
            diffs.clear();
            for y in (0..cell as usize).step_by(2) {
                let base = y * w as usize + (gx * cell) as usize;
                for x in (0..(cell as usize - 1)).step_by(2) {
                    let j = base + x;
                    diffs.push(((lum(j + 1) - lum(j)).abs() / std::f64::consts::SQRT_2) as f32);
                }
            }
            if diffs.len() < 64 {
                continue;
            }
            let mid = diffs.len() / 2;
            let med = *diffs.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            cell_sig.push(1.4826 * med as f64);
        }
    }
    if cell_sig.len() < 8 {
        return Ok(None);
    }
    cell_sig.sort_by(|a, b| a.total_cmp(b));
    Ok(Some(cell_sig[cell_sig.len() / 2] / bg_lum))
}

/// v68.37 深空背景扣除量 k (0..0.80): 显示颗粒预算反推。
/// 背景处显示 hp_mad ≈ C*(B/S)*rel/(1-k), C=2.0 由 M42 子集
/// (rel 0.00712 -> hp 0.93) 与 M45 (rel 0.080 -> hp 9.0) 标定;
/// M42 全量 rel 0.00128 时差分噪声被收缩额外压低, k 钳原 0.60
/// (0.75 实测核心 Y 128.6 过冲 Siril 107.2、品红 701px);
/// v68.38 B 14->20 后斜率 B/(1-k) 同步放大, k 钳收至 0.42
/// (扫描 B19/k0.60 核心 Y 133.8、core-field 80.1 过冲 Siril
/// 107.2/63.3, B14/k0.60 为 114.6/58.9; 定版首跑 B20/k0.50
/// 核心 Y 128.8、core-field 73.8 仍过冲, 收钳 0.42 使斜率
/// 34.5 回到 B14/k0.60 的 35 同档)。
/// v68.33 合并联动: B 线 ds_tex 减平滑后 M42 全量 rel_noise
/// 0.00129->0.00987 (纹理回收, 非噪声恶化), 旧 hp_cap=2.2
/// (B=14 细颗粒判定口径, 已被用户 Siril 同档判定取代) 下
/// k=1-2*(20/0.21)*0.00987/2.2=0.146<0.30 直接归零, 会把
/// A 线 B=20/k=0.42 定版斜率 34.5 抵消回 20。故 hp_cap
/// 默认 2.2->3.3: 恢复 k 钳 0.42 所需最小值
/// 2*(20/0.21)*0.00987/(1-0.42)=3.24, 取 3.3 留 2% 余量;
/// 预算 3.3 仍低于 Siril 同裁切 hp core 4.06/field 7.32,
/// 不靠放 k 追颗粒、只防 k 掉档。M45 rel 0.080 仍 k=0;
/// M42 子集 rel 0.0192 仍 k=0 (帧少悬崖残留, 如实标注)。
/// SF_DS_BG_HP_CAP=2.2 可复现旧掉档口径做对照。
/// k<0.30 直接归零 (暗天空组不扰动, M45 rel 0.080 -> k=0)。
/// SF_DS_BG_SUB=<k> 强制指定 (0=关, 逐字节回旧口径);
/// SF_DS_BG_HP_CAP 覆盖颗粒预算。
pub fn ds_bg_sub_k(rel_noise: Option<f64>) -> f64 {
    if let Ok(v) = std::env::var("SF_DS_BG_SUB") {
        if let Ok(k) = v.trim().parse::<f64>() {
            return k.clamp(0.0, 0.90);
        }
    }
    let rel = match rel_noise {
        Some(r) if r.is_finite() && r > 0.0 => r,
        _ => return 0.0,
    };
    let hp_cap = std::env::var("SF_DS_BG_HP_CAP")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(7.6)
        .max(0.1);
    let b = std::env::var("SF_DS_ASINH_B")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(TONE_DS_ASINH_B);
    let s = std::env::var("SF_DS_ASINH_S")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(TONE_DS_ASINH_S)
        .max(1e-6);
    if b <= 0.0 {
        return 0.0;
    }
    // v68.41: hp_cap 3.3->7.6, k 钳 0.42->0.55, 悬崖平滑。
    // 归因: core-field 过冲主项是 LC (+34 级) 与 MW 中位抬
    // (+19 级), 非 k 本身; LC 亮天空收至 0.7 后 k 可升至
    // 0.55 追纹理/颗粒 (Siril field hp 7.32, 预算 7.6 同档)。
    // 子集 rel 0.0192: k=1-190.5*0.0192/7.6=0.52 (旧悬崖
    // 直接归零); 全量 rel~0.01-0.015 钳 0.55; M45 rel
    // 0.080-0.096 k_raw<0 仍归零逐字节不变; 中间 rel
    // k_raw<0.30 时按 k_raw^2/0.30 平滑收, 无跳变。
    // SF_DS_BG_HP_CAP=3.3 可复现旧口径 (钳仍 0.55)。
    let k = 1.0 - 2.0 * (b / s) * rel / hp_cap;
    if k <= 0.0 {
        0.0
    } else if k < 0.30 {
        k * k / 0.30
    } else {
        k.min(0.55)
    }
}

/// v68.44 NGC7000 空间穹顶 (宽视场亮背景/大星云填满画幅):
/// 消融定量 (v6844 REPORT): 穹顶主因不是粗网格拉平/MW (关拉平
/// neb-bg 89->110 更糟, 关 MW 只 -5), 而是全局参照 LC 把枢轴已
/// 给出的宽域亮度差再放大 1.4 倍 (det 星云 +24.2/bg -11.7,
/// LC 贡献 neb-bg 50.3/89.2; lc0 四裁切 Y 与 Siril 差 <=2.5)。
/// 判别量 = LC 前 64px 格中位显示亮度 p90-p10 spread: NGC7000
/// 约 44+, M45/M42 约 11-14 (局域结构, LC 是其星云/核心抬升
/// 来源, 不得动)。LC 增益 x0.08, 且 B/k 再平衡 (B +4,
/// k x0.45; 同宽域 Y 下 asinh 峰值突出度更高, 星云 prom40
/// 复刻 379->477)。SF_DS_DOME=0 全关回 v68.33 口径;
/// 显式 SF_LC_GAIN/SF_DS_ASINH_B/SF_DS_BG_SUB 任一设置时
/// 穹顶门不介入 (消融臂口径优先)。
/// v68.34 合并重标定: 原门限 spread 16-36 按 v68.33 口径标定,
/// 合并亮天空门 (flat 全关/LC 0.7/k 钳 0.55) 后 M42 spread
/// 10.4->22.2 被误触发 g=0.23 (k 0.55->0.481, core lap
/// 4.61->4.46/field 45.4->47.4); M45 合并 spread 12.3,
/// NGC7000 43.2。门限移至 24-40: M42/M45 g=0, NGC g=1,
/// 中间场景仍 smoothstep (未标定, 如实残留)。
pub fn ds_dome_factor(spread: f64) -> f64 {
    let t = ((spread - 24.0) / 16.0).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// v68.44 拉平量随穹顶量级自适应: corr 网格最大相对偏差
/// NGC7000 0.335 / M45 0.11 / M42 0.066。偏差 <=0.14 保持
/// v68.39 半量 0.5 (M45/M42 逐字节不变), >=0.30 升至
/// 0.625 (复刻 flat alpha 1.25: 星云台座再降一档, 弱星
/// 相对突出度回升; 全量 1.0 会把星云吃到 Y -8 以下)。
pub fn ds_flat_scale(dome_dev: f64) -> f64 {
    let t = ((dome_dev - 0.14) / 0.16).clamp(0.0, 1.0);
    0.5 + 0.125 * (t * t * (3.0 - 2.0 * t))
}

/// v68.39 深空纹理保全门 (Siril 对齐 B 线): 用户 2026-12-21 拍板
/// 以 Siril 为标准、颗粒接受升到 Siril 同档后, 后期三项吃纹理的
/// 次因在深空档逐项收敛 (粗网格拉平吃翼部超额 / MW 收缩吃纹理带 /
/// purity 平滑吃像素纹理)。仅 tone_deepsky 档生效, 地景/纯天空
/// 逐字节不变; SF_DS_TEX=0 全关回 v68.32+弱星+M42 两 patch 口径,
/// SF_DS_TEX_FLAT/MW/PURITY/SAT=0 分项关 (消融/锚对账用)。
pub fn ds_tex() -> bool {
    tone_deepsky() && std::env::var("SF_DS_TEX").map(|v| v != "0").unwrap_or(true)
}
pub fn ds_tex_part(name: &str) -> bool {
    ds_tex() && std::env::var(name).map(|v| v != "0").unwrap_or(true)
}

/// v68.41 M42 攻坚: 亮天空门。后期前 (1_recon) 估计 rel_noise
/// 存入进程级状态 (linear.rs 每跑写入, 非深空档写 None);
/// rel_pre < 0.04 为亮天空 (M42 子集/全量、NGC7000 同档;
/// M45 暗天空 rel~0.08-0.1 不进门, 逐字节不变)。
/// SF_DS_BRIGHT=0/1 强制关/开 (消融)。亮天空下纹理回收
/// (flat 全关/purity 收/purity tau 收/MW 收缩关/LC 收)
/// 只作用本门内, 防带坏 M45 颗粒 (已超 Siril 同档)。
static DS_REL: std::sync::Mutex<Option<f64>> = std::sync::Mutex::new(None);
pub fn set_ds_rel(rel: Option<f64>) {
    if let Ok(mut g) = DS_REL.lock() {
        *g = rel;
    }
}
pub fn ds_rel() -> Option<f64> {
    DS_REL.lock().ok().and_then(|g| *g)
}
// v68.46: 穹顶因子跨 tone_phase->tone_strip 传递 (grain 亮天空门)。
// tone_phase 算出 g 后写入; 主遍 strip 读取。lc_med 预遍时为上一
// 渲染残值/0, 只影响参照中位估计 (量级可忽略, 同 grain 晕注释)。
static DS_DOME_G_MILLI: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn ds_dome_g() -> f32 {
    DS_DOME_G_MILLI.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0
}
fn set_ds_dome_g(g: f64) {
    DS_DOME_G_MILLI.store((g.clamp(0.0, 1.0) * 1000.0) as u32, std::sync::atomic::Ordering::Relaxed);
}
pub fn ds_bright() -> bool {
    if !ds_tex() {
        return false;
    }
    match std::env::var("SF_DS_BRIGHT").ok().as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => ds_rel().map(|r| r.is_finite() && r > 0.0 && r < 0.04).unwrap_or(false),
    }
}

/// 稳健平面+径向拟合 (粗网格拉平深空档): 12 格 p30 中星云格为正
/// 离群 (翼部超额被当梯度减掉, v68.37 消融 wing 超额 3.86%->1.66%)。
/// 以 z=a+b*x+c*y+d*(x^2+y^2) (格心归一坐标) IRLS Tukey 拟合,
/// 正残差 (星云) 强降权、负残差 (暗角/梯度) 弱降权, 拟合面代替
/// 邻域平滑格值作校正参照; 真梯度/暗角仍校正, 星云超额保留。
/// 返回每格拟合值; 奇异时 None (调用方回旧口径)。
pub fn robust_plane_cells(cell: &[[f64; 4]; 3], refr: f64) -> Option<[[f64; 4]; 3]> {
    let mut pts: Vec<(f64, f64, f64)> = Vec::new();
    for gy in 0..3 {
        for gx in 0..4 {
            let x = (gx as f64 + 0.5) / 2.0 - 1.0;
            let y = (gy as f64 + 0.5) / 1.5 - 1.0;
            pts.push((x, y, cell[gy][gx]));
        }
    }
    let basis = |x: f64, y: f64| [1.0, x, y, x * x + y * y];
    let mut wgt = vec![1.0f64; pts.len()];
    let mut coef = [refr, 0.0, 0.0, 0.0];
    for _ in 0..8 {
        // 加权最小二乘正规方程 4x4
        let mut ata = [[0f64; 4]; 4];
        let mut atb = [0f64; 4];
        for (i, &(x, y, z)) in pts.iter().enumerate() {
            let b = basis(x, y);
            for r in 0..4 {
                atb[r] += wgt[i] * b[r] * z;
                for c in 0..4 {
                    ata[r][c] += wgt[i] * b[r] * b[c];
                }
            }
        }
        // 高斯消元 (部分主元)
        let mut m = [[0f64; 5]; 4];
        for r in 0..4 {
            m[r][..4].copy_from_slice(&ata[r]);
            m[r][4] = atb[r];
        }
        for col in 0..4 {
            let piv = (col..4).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))?;
            if m[piv][col].abs() < 1e-12 {
                return None;
            }
            m.swap(col, piv);
            for r in 0..4 {
                if r != col {
                    let f = m[r][col] / m[col][col];
                    for c in col..5 {
                        m[r][c] -= f * m[col][c];
                    }
                }
            }
        }
        for r in 0..4 {
            coef[r] = m[r][4] / m[r][r];
        }
        // 残差尺度: MAD, 地板 1.5% ref 防过拟合噪声格
        let resid: Vec<f64> = pts
            .iter()
            .map(|&(x, y, z)| {
                let b = basis(x, y);
                z - (coef[0] * b[0] + coef[1] * b[1] + coef[2] * b[2] + coef[3] * b[3])
            })
            .collect();
        let mut absr: Vec<f64> = resid.iter().map(|r| r.abs()).collect();
        let scale = (1.4826 * median_of(&mut absr)).max(0.015 * refr.abs()).max(1e-9);
        for i in 0..pts.len() {
            // 正残差 (星云超额) 3σ 起 Tukey 降权; 负残差放宽到 6σ
            // (暗角/梯度是真背景结构, 只防极端格)。
            let lim = if resid[i] > 0.0 { 3.0 } else { 6.0 };
            let u = resid[i] / (lim * scale);
            wgt[i] = if u.abs() >= 1.0 { 0.0 } else { (1.0 - u * u).powi(2) };
        }
    }
    let mut out = [[0f64; 4]; 3];
    for (i, &(x, y, _)) in pts.iter().enumerate() {
        let b = basis(x, y);
        out[i / 4][i % 4] = coef[0] * b[0] + coef[1] * b[1] + coef[2] * b[2] + coef[3] * b[3];
    }
    Some(out)
}

/// v68.40 C线②: 低覆盖边缘色度中位修复。根因见 dng.rs
/// SF_LIN_NEG 注释: 线性负值钳零使近相消的 G 通道在低覆盖
/// 边缘 (有效帧数约 1-3) 中位塌陷, 形成顶/右品红彩噪带。
/// 全局去钳实测破坏调性标定 (M45 8帧: 背景 G 中位
/// 0.00262->0.00041, 星云 Y 中位 79->104, hp_mad 翻倍),
/// 故不全局改口径, 只在低覆盖区做色度中位修正。v1 加性
/// delta 三通道同加实测过亮 (M45 全量顶行中位
/// 79/84/97->98/111/113, 色度仅 30->28), 改 v2 亮度守恒:
/// 像素向"同亮度背景色度" L*bg_c/bg_lum 混合, 只改色相
/// 不改亮度。触发判据 delta_c = 背景中位 - 低覆盖
/// (n_eff<2.5) 中位, 最大相对偏差 <8% 或样本不足零改动。
/// 施加权重 a=smoothstep(1-n_eff/8), 亮度门控
/// gate=clamp(1-max(L-bg_lum,0)/(3*bg_lum)) 保星点/星云
/// 亮部不动。默认开 (M45 全量顶色度中位 30->17/p90 58->31,
/// M42 触发 max_frac 0.102 成片中位不变; 地景档调用方跳过),
/// SF_EDGE_REPAIR=0 逐字节回旧。返回最大 |delta|/bg 供诊断。
/// 低覆盖抽样步长: 候选 (步长 3 预数) <=20 万保持 3 (与旧样本一致);
/// 更多时按比例放大步长, 使全图均匀样本仍封顶约 20 万。
fn edge_sample_stride(candidates_at_stride3: usize) -> usize {
    if candidates_at_stride3 <= 200_000 {
        3
    } else {
        3 * candidates_at_stride3.div_ceil(200_000)
    }
}

pub fn edge_chroma_repair_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_cov: i32,
    valid: i32,
    w: i32,
    h: i32,
) -> PRes<f64> {
    if p_cov < 0 || valid < 4 {
        return Ok(0.0);
    }
    if std::env::var("SF_EDGE_REPAIR").map(|v| v == "0").unwrap_or(false) {
        return Ok(0.0);
    }
    let bg = match estimate_background_s(st, p_img, w, h)? {
        Some(b) if b[1] > 0.0 => b,
        _ => return Ok(0.0),
    };
    let bg_lum = 0.299 * bg[0] + 0.587 * bg[1] + 0.114 * bg[2];
    if bg_lum <= 0.0 {
        return Ok(0.0);
    }
    // 低覆盖像素抽样中位: 全图均匀抽样封顶约 20 万样本/通道。
    // 旧逻辑自上而下步长 3 采满 20 万即停, 大旋转帧低覆盖区超
    // 60 万像素时底/左/右边整片漏采, delta 只代表顶边。先只读
    // cov 数低覆盖候选总数, 再按总数定步长均匀采全图; 候选
    // <=20 万时步长仍为 3, 样本与旧逻辑逐一相同。
    const BAND: i32 = 256;
    let mut cand = 0usize;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let cov = band_b(st, p_cov, w, y0, rows)?;
        let mut j = 0usize;
        while j < cov.len() {
            if (cov[j] as f64 / 255.0 * valid as f64) < 2.5 {
                cand += 1;
            }
            j += 3;
        }
    }
    let stride = edge_sample_stride(cand);
    let mut samp: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let cov = band_b(st, p_cov, w, y0, rows)?;
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, y0, rows)?;
        }
        // 步长 3 (未超限) 保持旧条带内相位, 样本逐一相同;
        // 放大步长时用全局像素序号定相位, 条带边界不重置 (均匀性)。
        let base = (y0 as usize) * (w as usize);
        let mut j = if stride == 3 { 0 } else { (stride - base % stride) % stride };
        while j < cov.len() {
            let n_eff = cov[j] as f64 / 255.0 * valid as f64;
            if n_eff < 2.5 && samp[0].len() < 200_000 {
                for c in 0..3 {
                    samp[c].push(bands[c][j]);
                }
            }
            j += stride;
        }
    }
    if samp[0].len() < 1000 {
        return Ok(0.0);
    }
    let mut delta = [0f64; 3];
    let mut max_frac = 0f64;
    for c in 0..3 {
        samp[c].sort_by(|a, b| a.total_cmp(b));
        let med = samp[c][samp[c].len() / 2] as f64;
        delta[c] = (bg[c] - med).clamp(-0.8 * bg[c].abs(), 0.8 * bg[c].abs());
        if bg[c].abs() > 1e-12 {
            max_frac = max_frac.max((delta[c] / bg[c]).abs());
        }
    }
    if max_frac < 0.08 {
        return Ok(0.0);
    }
    if std::env::var("SF_DEBUG").is_ok() {
        eprintln!(
            "[edge-repair] bg={:?} delta={:?} max_frac={:.3} lowcov_samp={}",
            bg,
            delta,
            max_frac,
            samp[0].len()
        );
    }
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let cov = band_b(st, p_cov, w, y0, rows)?;
        // 本带无低覆盖像素则跳过读写
        if cov.iter().all(|&v| v as f64 / 255.0 * valid as f64 >= 8.0) {
            continue;
        }
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, y0, rows)?;
        }
        for j in 0..cov.len() {
            let n_eff = cov[j] as f64 / 255.0 * valid as f64;
            if n_eff >= 8.0 {
                continue;
            }
            let t = (1.0 - n_eff / 8.0).clamp(0.0, 1.0);
            let a = t * t * (3.0 - 2.0 * t);
            let lum = 0.299 * bands[0][j] as f64
                + 0.587 * bands[1][j] as f64
                + 0.114 * bands[2][j] as f64;
            let gate = (1.0 - (lum - bg_lum).max(0.0) / (3.0 * bg_lum)).clamp(0.0, 1.0);
            let k = a * gate;
            if k <= 0.0 {
                continue;
            }
            // v2 亮度守恒: 向同亮度背景色度混合
            for c in 0..3 {
                let target = lum * bg[c] / bg_lum;
                bands[c][j] =
                    (bands[c][j] as f64 + k * (target - bands[c][j] as f64)).max(0.0) as f32;
            }
        }
        for c in 0..3 {
            st.write_band_f(p_img[c], y0, &bands[c], rows)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(max_frac)
}

/// backgroundLayerS: 8px 块 40 百分位网格 (按 8 行带读) -> 上采样 -> box r=4, 结果写新 FP32 平面。
pub fn background_layer_s(st: &mut BandStore, p_ch: i32, w: i32, h: i32) -> PRes<i32> {
    let block = 8i32;
    let gw = (w + block - 1) / block;
    let gh = (h + block - 1) / block;
    let mut grid = vec![0f32; (gw * gh) as usize];
    let mut buf = vec![0f32; (block * block) as usize];
    for gy in 0..gh {
        let y0 = gy * block;
        let rows = block.min(h - y0);
        let band = band_f(st, p_ch, w, y0, rows)?;
        for gx in 0..gw {
            let x0 = gx * block;
            let x1 = w.min(x0 + block);
            let mut n = 0usize;
            for y in 0..rows as usize {
                let base = y * w as usize;
                for x in x0..x1 {
                    buf[n] = band[base + x as usize];
                    n += 1;
                }
            }
            buf[..n].sort_by(|a, b| a.total_cmp(b));
            grid[(gy * gw + gx) as usize] = buf[((0.40 * n as f64) as usize).min(n - 1)];
        }
    }
    let p_out = st.alloc(F32)?;
    const STRIP: i32 = 512;
    const M: i32 = 4;
    for y0 in (0..h).step_by(STRIP as usize) {
        let y1 = (y0 + STRIP).min(h);
        let sy0 = (y0 - M).max(0);
        let sy1 = (y1 + M).min(h);
        let sh = sy1 - sy0;
        let mut strip = vec![0f32; (sh * w) as usize];
        for y in sy0..sy1 {
            let fy = clamp_d((y as f64 + 0.5) * gh as f64 / h as f64 - 0.5, 0.0, (gh - 1) as f64);
            let gy0 = fy.floor() as i32;
            let gy1 = (gh - 1).min(gy0 + 1);
            let ty = fy - gy0 as f64;
            let sbase = ((y - sy0) * w) as usize;
            for x in 0..w {
                let fx = clamp_d(
                    (x as f64 + 0.5) * gw as f64 / w as f64 - 0.5,
                    0.0,
                    (gw - 1) as f64,
                );
                let gx0 = fx.floor() as i32;
                let gx1 = (gw - 1).min(gx0 + 1);
                let tx = fx - gx0 as f64;
                let g = |gy: i32, gx: i32| grid[(gy * gw + gx) as usize] as f64;
                strip[sbase + x as usize] = ((g(gy0, gx0) * (1.0 - tx) + g(gy0, gx1) * tx)
                    * (1.0 - ty)
                    + (g(gy1, gx0) * (1.0 - tx) + g(gy1, gx1) * tx) * ty) as f32;
            }
        }
        let blurred = box_blur(&strip, w, sh, gsi(4));
        let rows = y1 - y0;
        let mut out = vec![0f32; (rows * w) as usize];
        for y in y0..y1 {
            let sbase = ((y - sy0) * w) as usize;
            let base = ((y - y0) * w) as usize;
            out[base..base + w as usize].copy_from_slice(&blurred[sbase..sbase + w as usize]);
        }
        st.write_band_f(p_out, y0, &out, rows)?;
    }
    Ok(p_out)
}

/// A1 防漏光背景层 (v3.1.4): 与 background_layer_s 同结构, 但块
/// 百分位只取排除掩膜 (p_excl, U8, >0 = 排除) 外的像素; 有效像素
/// <8 的块标无效, 网格建成后以 4 邻域均值迭代填充 (掩膜区层值
/// 由周围块插值, 亮星翼光不进入背景层, 见 SQRING §4/§7)。
/// 上采样 + box r=4 与原函数逐式相同。
pub fn background_layer_sx(st: &mut BandStore, p_ch: i32, p_excl: i32, w: i32, h: i32) -> PRes<i32> {
    let block = 8i32;
    let gw = (w + block - 1) / block;
    let gh = (h + block - 1) / block;
    let mut grid = vec![f32::NAN; (gw * gh) as usize];
    let mut buf: Vec<f32> = Vec::with_capacity((block * block) as usize);
    for gy in 0..gh {
        let y0 = gy * block;
        let rows = block.min(h - y0);
        let band = band_f(st, p_ch, w, y0, rows)?;
        let excl = band_b(st, p_excl, w, y0, rows)?;
        for gx in 0..gw {
            let x0 = gx * block;
            let x1 = w.min(x0 + block);
            buf.clear();
            for y in 0..rows as usize {
                let base = y * w as usize;
                for x in x0..x1 {
                    if excl[base + x as usize] == 0 {
                        buf.push(band[base + x as usize]);
                    }
                }
            }
            if buf.len() >= 8 {
                buf.sort_by(|a, b| a.total_cmp(b));
                grid[(gy * gw + gx) as usize] = buf[((0.40 * buf.len() as f64) as usize).min(buf.len() - 1)];
            }
        }
    }
    // 无效块填充: 4 邻域均值迭代 (行主序原位, 确定性)
    loop {
        let mut filled = 0usize;
        let mut any_left = false;
        for gy in 0..gh {
            for gx in 0..gw {
                let i = (gy * gw + gx) as usize;
                if grid[i].is_nan() {
                    let mut s = 0f64;
                    let mut n = 0;
                    for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                        let (nx, ny) = (gx + dx, gy + dy);
                        if nx >= 0 && nx < gw && ny >= 0 && ny < gh {
                            let v = grid[(ny * gw + nx) as usize];
                            if !v.is_nan() {
                                s += v as f64;
                                n += 1;
                            }
                        }
                    }
                    if n > 0 {
                        grid[i] = (s / n as f64) as f32;
                        filled += 1;
                    } else {
                        any_left = true;
                    }
                }
            }
        }
        if filled == 0 {
            if any_left {
                for v in grid.iter_mut() {
                    if v.is_nan() {
                        *v = 0.0;
                    }
                }
            }
            break;
        }
    }
    let p_out = st.alloc(F32)?;
    const STRIP: i32 = 512;
    const M: i32 = 4;
    for y0 in (0..h).step_by(STRIP as usize) {
        let y1 = (y0 + STRIP).min(h);
        let sy0 = (y0 - M).max(0);
        let sy1 = (y1 + M).min(h);
        let sh = sy1 - sy0;
        let mut strip = vec![0f32; (sh * w) as usize];
        for y in sy0..sy1 {
            let fy = clamp_d((y as f64 + 0.5) * gh as f64 / h as f64 - 0.5, 0.0, (gh - 1) as f64);
            let gy0 = fy.floor() as i32;
            let gy1 = (gh - 1).min(gy0 + 1);
            let ty = fy - gy0 as f64;
            let sbase = ((y - sy0) * w) as usize;
            for x in 0..w {
                let fx = clamp_d(
                    (x as f64 + 0.5) * gw as f64 / w as f64 - 0.5,
                    0.0,
                    (gw - 1) as f64,
                );
                let gx0 = fx.floor() as i32;
                let gx1 = (gw - 1).min(gx0 + 1);
                let tx = fx - gx0 as f64;
                let g = |gy: i32, gx: i32| grid[(gy * gw + gx) as usize] as f64;
                strip[sbase + x as usize] = ((g(gy0, gx0) * (1.0 - tx) + g(gy0, gx1) * tx)
                    * (1.0 - ty)
                    + (g(gy1, gx0) * (1.0 - tx) + g(gy1, gx1) * tx) * ty) as f32;
            }
        }
        let blurred = box_blur(&strip, w, sh, gsi(4));
        let rows = y1 - y0;
        let mut out = vec![0f32; (rows * w) as usize];
        for y in y0..y1 {
            let sbase = ((y - sy0) * w) as usize;
            let base = ((y - y0) * w) as usize;
            out[base..base + w as usize].copy_from_slice(&blurred[sbase..sbase + w as usize]);
        }
        st.write_band_f(p_out, y0, &out, rows)?;
    }
    Ok(p_out)
}

/// 主档融合注入像素的分布统计 (诊断用): 3×3 分区计数 + 按"融合前均值/背景"分 4 档。
pub static METEOR_CELL: [std::sync::atomic::AtomicI64; 9] = [const { std::sync::atomic::AtomicI64::new(0) }; 9];
pub static METEOR_FRM_ALL: [std::sync::atomic::AtomicI64; 256] = [const { std::sync::atomic::AtomicI64::new(0) }; 256];
pub static METEOR_FRM_BOT: [std::sync::atomic::AtomicI64; 256] = [const { std::sync::atomic::AtomicI64::new(0) }; 256];
/// 被"天空级加严阈值"挡掉的通道像素数 (诊断)。
pub static METEOR_SKY_REJ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// 主档融合: 融合前均值 < 此倍数×背景 的像素视为"纯天空"。
pub const METEOR_SKY_LEVEL: f32 = 3.0; // v36.33: 1.3 → 3.0 (1.3–3 档 19.8 万 px 同为噪声尾, 原先没有加严)
/// 纯天空像素要求 (max−mean) 之外的绝对超出量至少为 此倍数×单帧噪声σ (0 = 关闭)。
pub const METEOR_SKY_NSIG: f32 = 10.0; // v36.32: 8 → 10 (实机 96% 天空级注入仅 8–10σ, 是彩噪主要来源)
/// 纯天空像素的"单帧尖峰"判据: (max−mean) 须 ≥ 此倍数 × 该像素自身的帧间亮度σ (0 = 关闭)。
/// 单帧里出现一次的瞬变 (66 帧中 1 帧) 比值约 √N×1.5≈12; 持续数帧的慢速目标 (k 帧) 约 1.5√(N/k);
/// 高斯噪声的最大值只有约 3.6, 随机电报噪声/抖动像素更低。实机 66 帧: 天空级注入 22.7 万 px 中
/// 95.6% 的超出量仅 8–10σ(全局), 呈噪声尾部形态, 且均匀分布在所有帧。
pub const METEOR_SKY_RATIO: f32 = 5.0;
pub static METEOR_SKY_RATIO_REJ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static METEOR_NOISE_SIG_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// 诊断: 天空级 (融合前均值/背景<1.3) 注入像素的 按帧序分布 / 超出量(σ)分档 / 星点 3 倍光晕内占比。
pub static METEOR_SKY_FRM: [std::sync::atomic::AtomicI64; 256] = [const { std::sync::atomic::AtomicI64::new(0) }; 256];
pub static METEOR_SKY_SIG: [std::sync::atomic::AtomicI64; 5] = [const { std::sync::atomic::AtomicI64::new(0) }; 5];
pub static METEOR_SKY_HALO: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static METEOR_SKY_TOT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static METEOR_LVL: [std::sync::atomic::AtomicI64; 4] = [const { std::sync::atomic::AtomicI64::new(0) }; 4];

/// 一级流星融合 (S 版): 含 v2.0.2 空间支撑守卫 (命中像素 3×3 内 >=3 个命中才注入)。
#[allow(clippy::too_many_arguments)]
pub fn blend_meteor_cov_s(
    st: &mut BandStore,
    p_mean: [i32; 3],
    p_max: [i32; 3],
    p_cov: i32,
    p_bg: [i32; 3],
    p_changed: i32,
    w: i32,
    h: i32,
    noise_sig: f32,
    // 星点否决圆盘 (x, y, 半径 px, 全分辨率坐标): 盘内的像素不参与融合。
    // 实机 66 帧: 星点边缘因 0.5–1.2 px 的帧间位置抖动, 在 max/mean 判据下被大量误判为瞬变
    // (主档注入 72 万 px, 远多于真实流星所需); 注入的是 66 帧最大值, 既拉长星点
    // (多帧偏移位置的并集, 呈平行四边形) 又抬高底噪。关融合后白颗粒/色度高频降 80–90%。
    veto: &[(f32, f32, f32)],
    p_arg: i32,
    sky_nsig: f32,
    p_sig: i32,
    sky_ratio: f32,
    // 参与叠加的帧数: 帧间 σ 做留一修正用。
    frames: i32,
) -> PRes<i32> {
    const BAND: i32 = 128;
    use std::sync::atomic::Ordering::Relaxed;
    for a in METEOR_CELL.iter() {
        a.store(0, Relaxed);
    }
    for a in METEOR_LVL.iter() {
        a.store(0, Relaxed);
    }
    METEOR_SKY_REJ.store(0, Relaxed);
    METEOR_SKY_HALO.store(0, Relaxed);
    METEOR_SKY_RATIO_REJ.store(0, Relaxed);
    METEOR_SKY_TOT.store(0, Relaxed);
    for a in METEOR_SKY_FRM.iter().chain(METEOR_SKY_SIG.iter()) {
        a.store(0, Relaxed);
    }
    METEOR_NOISE_SIG_BITS.store(noise_sig.to_bits(), Relaxed);
    for a in METEOR_FRM_ALL.iter().chain(METEOR_FRM_BOT.iter()) {
        a.store(0, Relaxed);
    }
    let mut changed = 0i32;
    // v68.33: 边缘带不注入 (低覆盖/源边框伪影整带误注入, M45
    // 顶边红带)。SF_METEOR_EDGE_PX 默认 48, =0 回旧口径。
    let edge_px = std::env::var("SF_METEOR_EDGE_PX")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(48)
        .max(0);
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let rows = y1 - y0;
        let sy0 = (y0 - 1).max(0);
        let sy1 = (y1 + 1).min(h);
        let sh = sy1 - sy0;
        let sn = (sh * w) as usize;
        let mut mean: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            mean[c] = band_f(st, p_mean[c], w, sy0, sh)?;
            mx[c] = band_f(st, p_max[c], w, sy0, sh)?;
            bg[c] = band_f(st, p_bg[c], w, sy0, sh)?;
        }
        let cov = band_b(st, p_cov, w, sy0, sh)?;
        let sgm = if p_sig >= 0 && sky_ratio > 0.0 { band_f(st, p_sig, w, sy0, sh)? } else { Vec::new() };
        let argb = if p_arg >= 0 { band_h(st, p_arg, w, sy0, sh)? } else { Vec::new() };
        // Java 口径: hit 为"任一通道通过"的像素掩膜 (支撑门按此掩膜计),
        // 逐通道通过结果另存, 决定每通道是否写入。
        let mut hit = vec![false; sn];
        let mut hit_ch = vec![false; sn * 3];
        let mut vmask = vec![false; sn];
        for &(vx, vy, vr) in veto {
            let ya = ((vy - vr).floor() as i32).max(sy0);
            let yb = ((vy + vr).ceil() as i32).min(sy1 - 1);
            if ya > yb {
                continue;
            }
            let xa = ((vx - vr).floor() as i32).max(0);
            let xb = ((vx + vr).ceil() as i32).min(w - 1);
            let r2 = vr * vr;
            for yy in ya..=yb {
                let dy = yy as f32 - vy;
                let row = ((yy - sy0) * w) as usize;
                for xx in xa..=xb {
                    let dx = xx as f32 - vx;
                    if dx * dx + dy * dy <= r2 {
                        vmask[row + xx as usize] = true;
                    }
                }
            }
        }
        // 诊断用: 星点 3 倍半径光晕掩膜 (不参与判定)
        let mut halo = vec![false; sn];
        for &(vx, vy, vr0) in veto {
            let vr = vr0 * 3.0;
            let ya = ((vy - vr).floor() as i32).max(sy0);
            let yb = ((vy + vr).ceil() as i32).min(sy1 - 1);
            if ya > yb {
                continue;
            }
            let xa = ((vx - vr).floor() as i32).max(0);
            let xb = ((vx + vr).ceil() as i32).min(w - 1);
            let r2 = vr * vr;
            for yy in ya..=yb {
                let dy = yy as f32 - vy;
                let row = ((yy - sy0) * w) as usize;
                for xx in xa..=xb {
                    let dx = xx as f32 - vx;
                    if dx * dx + dy * dy <= r2 {
                        halo[row + xx as usize] = true;
                    }
                }
            }
        }
        for j in 0..sn {
            if vmask[j] {
                continue;
            }
            if edge_px > 0 {
                let (ex, ey) = ((j as i32) % w, sy0 + (j as i32) / w);
                if ex < edge_px || ey < edge_px || ex >= w - edge_px || ey >= h - edge_px {
                    continue;
                }
            }
            let cov_frac = cov[j] as f32 / 255.0;
            let cov_s = METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac;
            // v67.4.14: p_sig 含流星帧自身, 单个离群值在 n 帧里的 z 最大只有
            // sqrt(n-1) (16 帧 3.9), 绿通道因此整条过不了 sky_ratio=5 的门,
            // 流星只剩红蓝 (发紫、带黑点)。改用扣掉最亮样本后的 σ。
            let sig_loo = if sgm.is_empty() {
                0.0
            } else if frames >= 4 {
                let n = frames as f32;
                let el = 0.299 * (mx[0][j] - mean[0][j]).max(0.0)
                    + 0.587 * (mx[1][j] - mean[1][j]).max(0.0)
                    + 0.114 * (mx[2][j] - mean[2][j]).max(0.0);
                let var = (n * sgm[j] * sgm[j] - el * el * n / (n - 1.0)) / (n - 1.0);
                var.max(noise_sig * noise_sig).sqrt()
            } else {
                sgm[j]
            };
            for c in 0..3 {
                let off = (METEOR_K1 * bg[c][j].max(0.0)).max(METEOR_NS1 * noise_sig) * cov_s;
                let mut pass = mx[c][j] > mean[c][j] * METEOR_RATIO_F + off && mx[c][j] > mean[c][j];
                if pass && sky_nsig > 0.0 && mean[1][j] < METEOR_SKY_LEVEL * bg[1][j].max(1e-6) {
                    // 纯天空像素: 流星/星点不会在这里出现"仅凭相对比"的命中, 多为噪声尾/单帧尖峰
                    if mx[c][j] - mean[c][j] <= sky_nsig * noise_sig * cov_s {
                        pass = false;
                        METEOR_SKY_REJ.fetch_add(1, Relaxed);
                    } else if !sgm.is_empty() && mx[c][j] - mean[c][j] < sky_ratio * sig_loo {
                        pass = false;
                        METEOR_SKY_RATIO_REJ.fetch_add(1, Relaxed);
                    }
                }
                hit_ch[c * sn + j] = pass;
                if pass {
                    hit[j] = true;
                }
            }
        }
        let mut chg = if p_changed >= 0 {
            band_b(st, p_changed, w, y0, rows)?
        } else {
            Vec::new()
        };
        let mut dirty = false;
        let mut chg_dirty = false;
        for y in y0..y1 {
            let base = ((y - y0) * w) as usize;
            let sbase = ((y - sy0) * w) as usize;
            for x in 0..w as usize {
                let j = base + x;
                let sj = sbase + x;
                if !hit[sj] {
                    continue;
                }
                // 3×3 支撑计数 (任一通道命中掩膜, 含自身; 与 Java 同口径)
                let mut cnt = 0i32;
                for dy in -1..=1 {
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
                        if hit[b2 + xx as usize] {
                            cnt += 1;
                        }
                    }
                }
                if cnt < 3 {
                    continue;
                }
                let mut any = false;
                let lvl_ratio = mean[1][sj] / bg[1][sj].max(1e-6);
                let g_before = mean[1][sj];
                for c in 0..3 {
                    if hit_ch[c * sn + sj] {
                        mean[c][sj] = mx[c][sj];
                        any = true;
                    }
                }
                if any {
                    let cell = ((y * 3 / h) * 3 + (x as i32 * 3 / w)) as usize;
                    METEOR_CELL[cell.min(8)].fetch_add(1, Relaxed);
                    let li = if lvl_ratio < 1.3 { 0 } else if lvl_ratio < 3.0 { 1 } else if lvl_ratio < 10.0 { 2 } else { 3 };
                    METEOR_LVL[li].fetch_add(1, Relaxed);
                    if li == 0 {
                        METEOR_SKY_TOT.fetch_add(1, Relaxed);
                        if halo[sj] {
                            METEOR_SKY_HALO.fetch_add(1, Relaxed);
                        }
                        let ex = (mx[1][sj] - g_before) / noise_sig.max(1e-9);
                        let bi = if ex < 10.0 { 0 } else if ex < 15.0 { 1 } else if ex < 25.0 { 2 } else if ex < 50.0 { 3 } else { 4 };
                        METEOR_SKY_SIG[bi].fetch_add(1, Relaxed);
                        if !argb.is_empty() {
                            METEOR_SKY_FRM[(argb[sj] as usize).min(255)].fetch_add(1, Relaxed);
                        }
                    }
                    if !argb.is_empty() {
                        let fi = (argb[sj] as usize).min(255); // 诊断分桶封顶 255, 轨迹归属走 U16 平面不受影响
                        METEOR_FRM_ALL[fi].fetch_add(1, Relaxed);
                        if y >= h * 2 / 3 {
                            METEOR_FRM_BOT[fi].fetch_add(1, Relaxed);
                        }
                    }
                    changed += 1;
                    dirty = true;
                    if p_changed >= 0 && chg[j] == 0 {
                        chg[j] = 1;
                        chg_dirty = true;
                    }
                }
            }
        }
        if dirty {
            for c in 0..3 {
                let mut out = vec![0f32; (rows * w) as usize];
                for y in y0..y1 {
                    let sbase = ((y - sy0) * w) as usize;
                    let base = ((y - y0) * w) as usize;
                    out[base..base + w as usize]
                        .copy_from_slice(&mean[c][sbase..sbase + w as usize]);
                }
                st.write_band_f(p_mean[c], y0, &out, rows)?;
            }
        }
        if chg_dirty {
            st.write_band_b(p_changed, y0, &chg, rows)?;
        }
    }
    Ok(changed)
}

fn principal_axis_aspect(cxx: f64, cyy: f64, cxy: f64) -> f64 {
    let trace = cxx.max(0.0) + cyy.max(0.0);
    let disc = ((cxx - cyy).powi(2) + 4.0 * cxy * cxy).sqrt();
    let major = ((trace + disc) * 0.5).max(0.0);
    let minor = ((trace - disc) * 0.5).max(0.0);
    (major / minor.max(1e-9)).sqrt()
}

fn find_root(parent: &mut [i32], mut x: i32) -> i32 {
    let mut r = x;
    while parent[r as usize] != r {
        r = parent[r as usize];
    }
    while parent[x as usize] != r {
        let n = parent[x as usize];
        parent[x as usize] = r;
        x = n;
    }
    r
}

fn kth_cov(hist: &[i32], hi: usize, k: i32) -> f64 {
    let mut acc = 0i32;
    let base = hi * 256;
    for b in 0..256 {
        acc += hist[base + b];
        if acc > k {
            return (b as f32 / 255.0) as f64;
        }
    }
    1.0
}

/// 圆盘列表在 [y0, y0+rows) 行带上的覆盖掩膜 (手动排除区用)。
pub fn disc_mask_band(discs: &[(f32, f32, f32)], w: i32, y0: i32, rows: i32) -> Vec<bool> {
    let mut m = vec![false; (w * rows) as usize];
    let y1 = y0 + rows;
    for &(vx, vy, vr) in discs {
        let ya = ((vy - vr).floor() as i32).max(y0);
        let yb = ((vy + vr).ceil() as i32).min(y1 - 1);
        if ya > yb {
            continue;
        }
        let xa = ((vx - vr).floor() as i32).max(0);
        let xb = ((vx + vr).ceil() as i32).min(w - 1);
        let r2 = vr * vr;
        for yy in ya..=yb {
            let dy = yy as f32 - vy;
            let row = ((yy - y0) * w) as usize;
            for xx in xa..=xb {
                let dx = xx as f32 - vx;
                if dx * dx + dy * dy <= r2 {
                    m[row + xx as usize] = true;
                }
            }
        }
    }
    m
}

/// 二级弱流星融合 (S 版): 流式两遍并查集标记, 与 Java 逐式一致。
#[allow(clippy::too_many_arguments)]
pub fn blend_meteor_weak_s(
    st: &mut BandStore,
    p_mean: [i32; 3],
    p_max: [i32; 3],
    p_cov: i32,
    p_bg: [i32; 3],
    p_changed: i32,
    w: i32,
    h: i32,
    noise_sig: f32,
    // 手动排除区 (圆盘, 全分辨率坐标): 盘内不产生弱信号候选
    exclude: &[(f32, f32, f32)],
) -> PRes<WeakStats> {
    let mut stats = WeakStats::default();
    const BAND: i32 = 256;
    // 阶段 1: 候选图
    let p_cand = st.alloc_zeroed(U8)?;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        let mean_l = luma_band(st, p_mean, w, y0, rows)?;
        let max_l = luma_band(st, p_max, w, y0, rows)?;
        let bg_l = luma_band(st, p_bg, w, y0, rows)?;
        let cov_q = band_b(st, p_cov, w, y0, rows)?;
        let mut cand = vec![0u8; n];
        let exm = if exclude.is_empty() { Vec::new() } else { disc_mask_band(exclude, w, y0, rows) };
        for j in 0..n {
            if !exm.is_empty() && exm[j] {
                continue;
            }
            let cov_frac = cov_q[j] as f32 / 255.0;
            let off = (METEOR_K2 * bg_l[j].max(0.0)).max(METEOR_NS2 * noise_sig)
                * (METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac);
            if max_l[j] > mean_l[j] * WEAK_RATIO_F + off {
                cand[j] = 1;
                stats.candidates += 1;
            }
        }
        st.write_band_b(p_cand, y0, &cand, rows)?;
    }
    if stats.candidates == 0 {
        st.free_plane(p_cand);
        return Ok(stats);
    }
    // 阶段 2: 逐行并查集标记
    let p_lab = st.alloc(U32)?;
    let mut parent: Vec<i32> = vec![0; 1024];
    let mut n_lab = 0i32;
    let mut prev_lab = vec![0i32; w as usize];
    let mut cur_lab = vec![0i32; w as usize];
    let mut prev_cand = vec![0u8; w as usize];
    let mut cur_cand = vec![0u8; w as usize];
    for y in 0..h {
        st.read_band_b(p_cand, y, &mut cur_cand, 1)?;
        for x in 0..w as usize {
            if cur_cand[x] == 0 {
                cur_lab[x] = 0;
                continue;
            }
            let mut nb = [0i32; 4];
            let mut nn = 0usize;
            if x > 0 && cur_cand[x - 1] != 0 {
                nb[nn] = cur_lab[x - 1];
                nn += 1;
            }
            if y > 0 {
                if x > 0 && prev_cand[x - 1] != 0 {
                    nb[nn] = prev_lab[x - 1];
                    nn += 1;
                }
                if prev_cand[x] != 0 {
                    nb[nn] = prev_lab[x];
                    nn += 1;
                }
                if x + 1 < w as usize && prev_cand[x + 1] != 0 {
                    nb[nn] = prev_lab[x + 1];
                    nn += 1;
                }
            }
            if nn == 0 {
                n_lab += 1;
                if n_lab as usize >= parent.len() {
                    parent.resize(parent.len() * 2, 0);
                }
                parent[n_lab as usize] = n_lab;
                cur_lab[x] = n_lab;
            } else {
                let rep = nb[0];
                let r0 = find_root(&mut parent, nb[0]);
                for i in 1..nn {
                    let r = find_root(&mut parent, nb[i]);
                    if r != r0 {
                        parent[r as usize] = r0;
                    }
                }
                cur_lab[x] = rep;
            }
        }
        st.write_band_i(p_lab, y, &cur_lab, 1)?;
        std::mem::swap(&mut prev_lab, &mut cur_lab);
        std::mem::swap(&mut prev_cand, &mut cur_cand);
    }
    // 阶段 3: 每根统计
    let nl = (n_lab + 1) as usize;
    let mut cnt = vec![0i32; nl];
    let mut minx = vec![w; nl];
    let mut maxx = vec![0i32; nl];
    let mut miny = vec![h; nl];
    let mut maxy = vec![0i32; nl];
    let mut lab_row = vec![0i32; w as usize];
    for y in 0..h {
        st.read_band_i(p_lab, y, &mut lab_row, 1)?;
        for x in 0..w {
            let lab = lab_row[x as usize];
            if lab == 0 {
                continue;
            }
            let r = find_root(&mut parent, lab) as usize;
            cnt[r] += 1;
            if x < minx[r] {
                minx[r] = x;
            }
            if x > maxx[r] {
                maxx[r] = x;
            }
            if y < miny[r] {
                miny[r] = y;
            }
            if y > maxy[r] {
                maxy[r] = y;
            }
        }
    }
    let mut total_comp = 0i32;
    let mut size_ok = vec![false; nl];
    for r in 1..nl {
        if cnt[r] == 0 {
            continue;
        }
        total_comp += 1;
        let diag = (((maxx[r] - minx[r]) as f64).powi(2) + ((maxy[r] - miny[r]) as f64).powi(2)).sqrt();
        size_ok[r] = diag >= WEAK_MIN_DIAG as f64
            && cnt[r] >= WEAK_MIN_PIXELS
            && cnt[r] <= WEAK_MAX_PIXELS
            && (cnt[r] as f32) <= WEAK_MAX_COUNT_PER_DIAG * diag as f32 + 40.0;
    }
    // 几何二次筛选：用像素坐标协方差的主/次轴比判断细长性，而非包围盒宽高比。
    // 因此斜向直线不会因包围盒近似正方形而被误拒；紧凑噪声团会被排除。
    let mut moment_idx = vec![-1i32; nl];
    let mut moment_roots = Vec::new();
    for r in 1..nl {
        if size_ok[r] {
            moment_idx[r] = moment_roots.len() as i32;
            moment_roots.push(r);
        }
    }
    if !moment_roots.is_empty() {
        let mut sx = vec![0.0f64; moment_roots.len()];
        let mut sy = vec![0.0f64; moment_roots.len()];
        let mut sxx = vec![0.0f64; moment_roots.len()];
        let mut syy = vec![0.0f64; moment_roots.len()];
        let mut sxy = vec![0.0f64; moment_roots.len()];
        for y in 0..h {
            st.read_band_i(p_lab, y, &mut lab_row, 1)?;
            for x in 0..w as usize {
                let lab = lab_row[x];
                if lab == 0 { continue; }
                let root = find_root(&mut parent, lab) as usize;
                let mi = moment_idx[root];
                if mi < 0 { continue; }
                let k = mi as usize;
                let xf = x as f64;
                let yf = y as f64;
                sx[k] += xf;
                sy[k] += yf;
                sxx[k] += xf * xf;
                syy[k] += yf * yf;
                sxy[k] += xf * yf;
            }
        }
        for (k, &root) in moment_roots.iter().enumerate() {
            let n = cnt[root] as f64;
            let cxx = (sxx[k] / n - (sx[k] / n).powi(2)).max(0.0);
            let cyy = (syy[k] / n - (sy[k] / n).powi(2)).max(0.0);
            let cxy = sxy[k] / n - (sx[k] / n) * (sy[k] / n);
            let aspect = principal_axis_aspect(cxx, cyy, cxy);
            if !aspect.is_finite() || aspect < WEAK_MIN_ASPECT {
                size_ok[root] = false;
            }
        }
    }
    // 阶段 4: 覆盖中位数 (256 桶直方图)
    let mut hist_idx = vec![-1i32; nl];
    let mut n_hist = 0usize;
    for r in 1..nl {
        if size_ok[r] {
            hist_idx[r] = n_hist as i32;
            n_hist += 1;
        }
    }
    let mut kept = vec![false; nl];
    if n_hist > 0 {
        let mut hist = vec![0i32; n_hist * 256];
        let mut cov_row = vec![0u8; w as usize];
        for y in 0..h {
            st.read_band_i(p_lab, y, &mut lab_row, 1)?;
            st.read_band_b(p_cov, y, &mut cov_row, 1)?;
            for x in 0..w as usize {
                let lab = lab_row[x];
                if lab == 0 {
                    continue;
                }
                let hi = hist_idx[find_root(&mut parent, lab) as usize];
                if hi >= 0 {
                    hist[hi as usize * 256 + cov_row[x] as usize] += 1;
                }
            }
        }
        for r in 1..nl {
            let hi = hist_idx[r];
            if hi < 0 {
                continue;
            }
            let n = cnt[r];
            let med = if n % 2 == 1 {
                kth_cov(&hist, hi as usize, n / 2)
            } else {
                (kth_cov(&hist, hi as usize, n / 2 - 1) + kth_cov(&hist, hi as usize, n / 2)) / 2.0
            };
            if med >= WEAK_MIN_MED_COV {
                kept[r] = true;
            }
        }
    }
    for r in 1..nl {
        if kept[r] {
            stats.kept_components += 1;
        }
    }
    stats.rejected_components = total_comp - stats.kept_components;
    // 阶段 5: 注入
    if stats.kept_components > 0 {
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let n = (rows * w) as usize;
            let lab = band_i(st, p_lab, w, y0, rows)?;
            let mut mean: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mean[c] = band_f(st, p_mean[c], w, y0, rows)?;
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            let cov_q = band_b(st, p_cov, w, y0, rows)?;
            let mut chg = if p_changed >= 0 {
                band_b(st, p_changed, w, y0, rows)?
            } else {
                Vec::new()
            };
            let mut dirty = false;
            let mut chg_dirty = false;
            for j in 0..n {
                let l = lab[j];
                if l == 0 || !kept[find_root(&mut parent, l) as usize] {
                    continue;
                }
                let cov_frac = cov_q[j] as f32 / 255.0;
                let cov_s = METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac;
                let mut hit = false;
                for c in 0..3 {
                    let off = (METEOR_K2 * bg[c][j].max(0.0)).max(METEOR_NS2 * noise_sig) * cov_s;
                    if mx[c][j] > mean[c][j] * WEAK_RATIO_F + off && mx[c][j] > mean[c][j] {
                        mean[c][j] = mx[c][j];
                        hit = true;
                    }
                }
                if hit {
                    stats.kept_pixels += 1;
                    dirty = true;
                    if p_changed >= 0 && chg[j] == 0 {
                        chg[j] = 1;
                        chg_dirty = true;
                    }
                }
            }
            if dirty {
                for c in 0..3 {
                    st.write_band_f(p_mean[c], y0, &mean[c], rows)?;
                }
            }
            if chg_dirty {
                st.write_band_b(p_changed, y0, &chg, rows)?;
            }
        }
    }
    st.free_plane(p_cand);
    st.free_plane(p_lab);
    Ok(stats)
}

/// v68.36 弱星 PSF 匹配滤波保护门: mf=gauss1.2(lum-box5(lum))/MAD,
/// 软门 t0..t1 后 box r1 羽化。PSF 形弱星响应集中、单 px 尖峰摊低。
/// v68.42 B-08/B-09 消融旋钮 (默认=现行逐字节不变):
/// SF_PURITY_MF_SIGMA 核宽 (默认 1.2; 线性 PSF σ≈2.5, 核宽
/// 自适应候选), SF_PURITY_MF_FEATHER 羽化半径 (默认 1)。
/// 注: MAD 逐 256 行条带独立估计, 成品折叠剖面实测条带边界
/// hp 跳变 ratio 1.000 (无接缝, 样本 ~20 万/条带), 不改全局。
pub fn purity_mf_gate(lum: &[f32], w: i32, sh: i32, t0: f32, t1: f32) -> Vec<f32> {
    let n = lum.len();
    let bg5 = box_blur(lum, w, sh, gsi(5));
    let hp: Vec<f32> = (0..n).map(|j| lum[j] - bg5[j]).collect();
    let sigma = std::env::var("SF_PURITY_MF_SIGMA")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or_else(|| gs(1.2));
    let mf = if (sigma - 1.2).abs() < 1e-9 {
        gauss_blur12(&hp, w, sh)
    } else {
        gauss_blur_sigma(&hp, w, sh, sigma.clamp(0.4, 4.0))
    };
    let mut msamp: Vec<f32> = (0..n).step_by(7).map(|j| mf[j].abs()).collect();
    let mmid = msamp.len() / 2;
    let msig = (1.4826 * *msamp.select_nth_unstable_by(mmid, |a, b| a.total_cmp(b)).1).max(1e-9);
    let mut gate = vec![0f32; n];
    for j in 0..n {
        gate[j] = ((mf[j] / msig - t0) / (t1 - t0)).clamp(0.0, 1.0);
    }
    let feather = std::env::var("SF_PURITY_MF_FEATHER")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or_else(|| gsi(1))
        .clamp(0, 16);
    if feather == 0 {
        gate
    } else {
        box_blur(&gate, w, sh, feather)
    }
}

/// 背景专用平滑 (S 版): 中值+高斯级联, protect 羽化混合。
/// `level`: 0 = 轻, 1 = 标准 (两档都让开暗星), 2 = 强 (不让开, 暗星会变胖)。
pub fn smooth_background_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    p_protect: i32,
    level: i32,
    p_fg: i32, // >=0: 天空侧前景因子 (1=前景), 前景不参与背景平滑 (v68.23)
    p_fg_full: i32, // >=0: 完整前景因子 (含地面); v68.26 细节保护只作用天空
) -> PRes<()> {
    const STRIP: i32 = 256;
    let m_margin: i32 = gsi(12);
    // (暗星起保倍数, 全保倍数, 混合强度)
    let (k0, k1, strength) = match level {
        0 => (1.5f32, 3.0f32, 0.6f32),
        1 => (2.5, 4.5, 1.0),
        _ => (0.0, 0.0, 1.0),
    };
    // v68.33 弱星保留扫描旋钮 (默认 = 现行值, 扫描定版后改默认):
    // SF_PURITY_K0/K1 暗星起保/全保倍数, SF_PURITY_STRENGTH 平滑强度。
    let (k0, k1, strength) = if level < 2 {
        let e = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(d);
        let k0 = e("SF_PURITY_K0", k0).max(0.0);
        let k1 = e("SF_PURITY_K1", k1).max(k0 + 0.01);
        (k0, k1, e("SF_PURITY_STRENGTH", strength).clamp(0.0, 1.0))
    } else {
        (k0, k1, strength)
    };
    // v68.39 深空档: purity 平滑吃像素纹理 (v68.37 段 dump core px
    // 带 -29%)。标准档 strength=1.0 全量 median3+gauss1.2 混合在
    // 深空档封顶 0.6 (=轻档强度, 暗星门 k0/k1 不动); 显式
    // SF_PURITY_STRENGTH 仍覆盖。SF_DS_TEX=0/SF_DS_TEX_PURITY=0 回旧。
    let strength = if ds_tex_part("SF_DS_TEX_PURITY")
        && std::env::var("SF_PURITY_STRENGTH").is_err()
    {
        strength.min(
            std::env::var("SF_DS_TEX_PURITY_CAP")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(if ds_bright() { 0.15 } else { 0.6 }) // v68.46: 亮天空 cap 0.3->0.15 (M42 消融 lap+1.6% 锚不动)
                .clamp(0.0, 1.0),
        )
    } else {
        strength
    };
    // v68.25 细节感知纯净平滑 (仅轻/标准档): v68.24 消融坐实背景平滑
    // (median3+gauss1.2 全量混合) 吃银河高频细节 (purity 关银河 lap
    // 6.74->8.69, 但天空 σ 0.84->1.31)。两重保护, 平坦背景照常平滑:
    // (1) 相干纹理保护: small 的梯度能量经 box r4 平滑后与条带中位比,
    //     银河尘埃带/星云团等持续纹理处减弱平滑, 随机噪声梯度不相干、
    //     平滑后能量低, 不触发;
    // (2) 细节层软阈值回注: |lum-small| 超过 tau*σ_d 的部分按 alpha
    //     比例保留 (等效该像素平滑权重乘 (1-f)), 强边缘/星点邻域保住,
    //     噪声量级细节仍被平滑。
    // SF_PURITY_DETAIL=0 精确回 v68.24 口径; 其余 env 为扫描旋钮。
    let envf = |k: &str, d: f32| {
        std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(d)
    };
    let detail_on = level < 2
        && std::env::var("SF_PURITY_DETAIL").map(|v| v != "0").unwrap_or(true);
    let tex0 = envf("SF_PURITY_TEX0", 0.7); // v68.26 定版 (旧 1.0)
    let tex1 = envf("SF_PURITY_TEX1", 1.4).max(tex0 + 0.01);
    let tex_max = envf("SF_PURITY_TEX_MAX", 0.95).clamp(0.0, 1.0);
    // v68.39 深空档细节回注软阈值 tau 0.7->0.35 (弱纹理 d~tau 时
    // 回注比例 f=alpha*(d-tau)/d 近零, 纹理被平滑吃掉; 显式
    // SF_PURITY_TAU 覆盖, SF_DS_TEX_PURITY=0 回 0.7)。
    let tau_default = if ds_tex_part("SF_DS_TEX_PURITY") { if ds_bright() { 0.2 } else { 0.35 } } else { 0.7 };
    let tau_k = envf("SF_PURITY_TAU", tau_default).max(0.0);
    let alpha = envf("SF_PURITY_ALPHA", 1.0).clamp(0.0, 1.0);
    // 上一条带写回前的尾部原值: 暗星判定要看邻域, 不能读到已平滑的行。
    let mut carry: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for y0 in (0..h).step_by(STRIP as usize) {
        crate::progress::check();
        let y1 = (y0 + STRIP).min(h);
        let sy0 = (y0 - m_margin).max(0);
        let sy1 = (y1 + m_margin).min(h);
        let sh = sy1 - sy0;
        let prot = band_b(st, p_protect, w, sy0, sh)?;
        let mut bw = vec![0f32; (sh * w) as usize];
        for j in 0..bw.len() {
            bw[j] = if prot[j] != 0 { 0.0 } else { 1.0 };
        }
        if p_fg >= 0 {
            let fg = band_f(st, p_fg, w, sy0, sh)?;
            for j in 0..bw.len() {
                bw[j] *= 1.0 - fg[j].clamp(0.0, 1.0);
            }
        }
        let mut bw_soft = box_blur(&bw, w, sh, gsi(3));
        let mut strips: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            strips[c] = band_f(st, p_img[c], w, sy0, sh)?;
            let head = carry[c].len();
            strips[c][..head].copy_from_slice(&carry[c]);
        }
        if y1 < h {
            let from = (((y1 - m_margin).max(0) - sy0) * w) as usize;
            let to = ((y1 - sy0) * w) as usize;
            for c in 0..3 {
                carry[c] = strips[c][from..to].to_vec();
            }
        }
        if level < 2 {
            let n = (sh * w) as usize;
            let mut lum = vec![0f32; n];
            for j in 0..n {
                lum[j] = 0.299 * strips[0][j] + 0.587 * strips[1][j] + 0.114 * strips[2][j];
            }
            // 暗星: 小尺度亮度高出周围 (高通) 超过噪声若干倍
            let small = gauss12_scaled(&median3(&lum, w, sh), w, sh);
            let wide = box_blur(&small, w, sh, gsi(6));
            let mut dev: Vec<f32> = (0..n).step_by(7).map(|j| (small[j] - wide[j]).abs()).collect();
            let mid = dev.len() / 2;
            let sig = (1.4826 * *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1).max(1e-7);
            let mut star = vec![0f32; n];
            for j in 0..n {
                let z = (small[j] - wide[j]) / sig;
                star[j] = ((z - k0) / (k1 - k0)).clamp(0.0, 1.0);
            }
            let star = box_blur(&star, w, sh, gsi(1));
            for j in 0..n {
                bw_soft[j] *= strength * (1.0 - (star[j] * 1.5).min(1.0));
            }
            // v68.36 弱星 PSF 匹配滤波保护 (换判据): 旧 z=(small-wide)/σ
            // 先 median3 再高斯, 弱星峰被中值压低、wide 又含星通量, z 对
            // 5-6σ 真星与噪声团区分差 (离线 ROC: z>=2.5 真星保留 98.4%/
            // 噪声误保 2.9%)。新判据 mf=gauss1.2(lum-box5(lum))/MAD:
            // PSF (σ≈1.18px, 亮星邻比 0.70 实测) 匹配响应集中, 单 px
            // 尖峰/噪声团 (邻比 ~0.35) 响应摊低; ROC mf>=3.0 保留
            // 100%/误保 2.8%, mf>=3.5 保留 98.8%/误保 0.7% (M45 28 帧
            // purity0 平面, PSF 形真星 vs 噪声形峰)。软门 t0..t1 与旧
            // star 门取 max (只减平滑权重, 不新增平滑)。SF_PURITY_MF=0
            // 精确回 v68.32; SF_PURITY_MF_T0/T1 为扫描旋钮。
            if std::env::var("SF_PURITY_MF").map(|v| v != "0").unwrap_or(true) {
                let t0 = envf("SF_PURITY_MF_T0", 2.5).max(0.0);
                let t1 = envf("SF_PURITY_MF_T1", 4.0).max(t0 + 0.01);
                // v68.42 B-09 消融: SF_PURITY_MF_GAIN 门增益 (默认
                // 1.5 硬截断, gate>=0.67 平滑全关留硬噪环候选;
                // =1.0 为 smoothstep 式软过渡对照)。
                let mf_gain = envf("SF_PURITY_MF_GAIN", 1.5).clamp(0.0, 3.0);
                let gate = purity_mf_gate(&lum, w, sh, t0, t1);
                for j in 0..n {
                    bw_soft[j] *= 1.0 - (gate[j] * mf_gain).min(1.0);
                }
            }
            if detail_on {
                // (1) 相干纹理能量: 梯度能量 box r4 平滑 (噪声不相干被摊低)
                let wu = w as usize;
                let mut e2 = vec![0f32; n];
                for y in 0..sh as usize {
                    let ym = if y == 0 { 0 } else { y - 1 };
                    let yp = if y + 1 >= sh as usize { sh as usize - 1 } else { y + 1 };
                    for x in 0..wu {
                        let xm = if x == 0 { 0 } else { x - 1 };
                        let xp = if x + 1 >= wu { wu - 1 } else { x + 1 };
                        let gx = small[y * wu + xp] - small[y * wu + xm];
                        let gy = small[yp * wu + x] - small[ym * wu + x];
                        e2[y * wu + x] = gx * gx + gy * gy;
                    }
                }
                let e2s = box_blur(&e2, w, sh, gsi(4));
                let mut esamp: Vec<f32> =
                    (0..n).step_by(7).map(|j| e2s[j].max(0.0).sqrt()).collect();
                let emid = esamp.len() / 2;
                let e_med = (*esamp
                    .select_nth_unstable_by(emid, |a, b| a.total_cmp(b))
                    .1)
                    .max(1e-9);
                // (2) 细节层 σ_d: lum-small 的 MAD
                let mut dsamp: Vec<f32> =
                    (0..n).step_by(7).map(|j| (lum[j] - small[j]).abs()).collect();
                let dmid = dsamp.len() / 2;
                let sig_d = (1.4826
                    * *dsamp.select_nth_unstable_by(dmid, |a, b| a.total_cmp(b)).1)
                    .max(1e-9);
                let tau = tau_k * sig_d;
                // v68.26: 细节保护只作用天空。v68.25 地面/树冠纹理
                // (含紫色噪粒) 同样触发相干纹理保护、平滑被削,
                // 地面 B/G 1.185->1.250 变紫 (用户判定)。完整前景
                // 因子处保护权重按 (1-fg) 渐隐, 地面恢复全量平滑;
                // SF_PURITY_DETAIL_FG=0 回 v68.25 全图保护。
                let fg_full = if p_fg_full >= 0
                    && std::env::var("SF_PURITY_DETAIL_FG").map(|v| v != "0").unwrap_or(true)
                {
                    band_f(st, p_fg_full, w, sy0, sh)?
                } else {
                    Vec::new()
                };
                for j in 0..n {
                    if bw_soft[j] <= 0.0 {
                        continue;
                    }
                    let er = e2s[j].max(0.0).sqrt() / e_med;
                    let t = ((er - tex0) / (tex1 - tex0)).clamp(0.0, 1.0);
                    let p_tex = t * t * (3.0 - 2.0 * t);
                    let d = (lum[j] - small[j]).abs();
                    let f = if d > tau { alpha * (d - tau) / d } else { 0.0 };
                    let keep = (1.0 - tex_max * p_tex) * (1.0 - f);
                    let sky_w = if fg_full.len() == n {
                        1.0 - fg_full[j].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    bw_soft[j] *= 1.0 - sky_w * (1.0 - keep);
                }
            }
        }
        for c in 0..3 {
            let strip = &strips[c];
            let blur = gauss_blur12(&median3(strip, w, sh), w, sh);
            let rows = y1 - y0;
            let mut out = band_f(st, p_img[c], w, y0, rows)?;
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let m = bw_soft[sbase + x];
                    if m <= 0.0 {
                        continue;
                    }
                    let j = base + x;
                    out[j] = out[j] + m * (blur[sbase + x] - out[j]);
                }
            }
            st.write_band_f(p_img[c], y0, &out, rows)?;
        }
    }
    Ok(())
}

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
    if ds_tex_part("SF_DS_TEX_FLAT") {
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
    if std::env::var("SF_DEBUG").is_ok() {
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
                ds_tex_part("SF_DS_TEX_FLAT")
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
    let fscale = if ds_tex_part("SF_DS_TEX_FLAT") {
        std::env::var("SF_DS_TEX_FLAT_SCALE")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_else(|| {
                if std::env::var("SF_DS_DOME").map(|v| v == "0").unwrap_or(false) {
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
    if std::env::var("SF_DEBUG").is_ok() {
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
    let legacy_flat = std::env::var("SF_FLAT_LEGACY").map(|v| v == "1").unwrap_or(false);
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
    let grad_amt: f64 = std::env::var("SF_GRAD_AMT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.5);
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

/// 银河增强档位增益: 标准档与 Java 完全一致 (观感不变)。
pub const MW_GAINS_STD: [f32; 4] = [1.10, 1.35, 1.40, 1.25];
/// 强档增益 (修复 #3): v3.0 提升值, 由合成 RAW 口径实测标定
/// (凸显 >= +8%, 光晕环带 <= 5%, 背景色比漂移 <= 0.012)。
pub const MW_GAINS_STRONG: [f32; 4] = [1.25, 3.00, 3.30, 2.40]; // 实测调参 (mwprobe): 凸显 +8.51%, 光晕 +3.48%, 色比漂移 0

/// 十字 (曼哈顿 1) 最大膨胀, 边缘钳制。两次调用 = 曼哈顿 2。
fn dilate_cross(src: &[f32], w: i32, h: i32) -> Vec<f32> {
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
fn dilate_disk(src: &[f32], w: i32, h: i32, r: i32) -> Vec<f32> {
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

fn soft_strip(mask: &[u8], w: i32, rows: i32) -> Vec<f32> {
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
fn sector_median_ref(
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
    let envf = |k: &str, d: f32| {
        std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(d)
    };
    let gscale = envf("SF_MW_GAIN_SCALE", if level >= 2 { 1.0 } else { 1.5 }).max(0.0); // v68.26 标准档定版
    let gains: [f32; 4] = gains_in.map(|g| 1.0 + (g - 1.0) * gscale);
    let sat: f32 = if level >= 2 { 1.12 } else { 1.06 };
    // v68.39 深空档: det 软阈值收缩是 MW 吃纹理带的主项 (v68.37 段
    // dump b1-b4 带通 MAD -20~-40%; 本线消融见 REPORT)。深空档
    // shrink 再乘 SF_DS_TEX_MW_SHRINK (默认 0.25, 即标准档
    // 0.015*bg -> 0.00375*bg); SF_DS_TEX=0/SF_DS_TEX_MW=0 回旧。
    let ds_shrink = if ds_tex_part("SF_DS_TEX_MW") {
        envf("SF_DS_TEX_MW_SHRINK", if ds_bright() { 0.0 } else { 0.25 }).clamp(0.0, 1.0) as f64
    } else {
        1.0
    };
    let shrink_t: f32 = ((if level >= 2 { 0.075 } else { 0.06 })
        * envf("SF_MW_SHRINK_SCALE", if level >= 2 { 1.0 } else { 0.25 }).max(0.0) as f64 // v68.33 弱星扫描: NGC6 星数 +6~17%, sigma +7~13% (mw=0 星数相近 sigma +19~26%)
        * ds_shrink
        * bg_lum.max(1e-5)) as f32;
    if std::env::var("SF_DEBUG").is_ok() {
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
    let f2_delta: f32 = if std::env::var("SF_NO_F2").is_err() {
        let mult: f64 = std::env::var("SF_F2D")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.015);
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
    let sect_floor = f2_delta > 0.0 && std::env::var("SF_NO_SECTFLOOR").is_err();
    let f2_radius: i32 = std::env::var("SF_F2R")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| ((42.0 * rs).round() as i32).max(8));
    let f2_grid: i32 = std::env::var("SF_SECTG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    // v3.1.5 线二 F1 试验 (默认关, SF_F1=1 启用): s3/s4 盒核换
    // 高斯核。主机实测 (25 帧): 强档沟深 0.9757→0.9741 无改善,
    // 轮廓 4-fold 反升 (标准 3.69→5.25px, 强档 4.80→5.82px),
    // 故不作默认 — 治沟走 F2 加大 δ 路线 (REPORT §27)。
    // SF_NO_F1=1 亦强制关 (对照跑口径不变)。
    let use_f1 = std::env::var("SF_F1").is_ok() && std::env::var("SF_NO_F1").is_err();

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
    let use_a1 = p_protect >= 0 && std::env::var("SF_NO_A1").is_err();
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
    let decouple = use_a1 && std::env::var("SF_NO_DECOUPLE").is_err();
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
    let bp_decouple = use_a1 && std::env::var("SF_NO_BP_DECOUPLE").is_err();
    // 输出域混合构造 (线一第二构造, 验收旋钮): SF_BP_OUTBLEND=1
    // 时 bp 改走「两基底各重建、输出按 bp_ps 混合」— 见带内
    // bp_reconstruct 处的说明。场门首轮数据 (基底混合构造未达
    // ≲0.4%) 后引入, 两构造以场门 + 星周门数据裁决出货默认。
    let bp_outblend = bp_decouple && std::env::var("SF_BP_OUTBLEND").is_ok();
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
            let hd: i32 = std::env::var("SF_HALO_D").ok().and_then(|v| v.parse().ok()).unwrap_or(12);
            Some(dilate_disk(&protect_soft, w, sh, hd))
        } else {
            None
        };
        // 线一 (b): det 基底的混合权重。强档直接借用 halo_soft，
        // 标准档才单独计算 6px 膨胀；避免复制整条带的 halo 缓冲区。
        let det_plain = decouple && std::env::var("SF_DET_PLAIN").is_ok();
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
        let bp_plain = bp_decouple && std::env::var("SF_BP_PLAIN").is_ok();
        let bp_ps: Option<Vec<f32>> = if bp_decouple && !bp_plain {
            let d = std::env::var("SF_BP_DILATE")
                .ok()
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(14);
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
                let s4 = if use_f1 {
                    gauss_blur_boxes(base, w, sh, ((r4 * r4 + r4) as f64 / 3.0).sqrt())
                } else {
                    box_blur(base, w, sh, r4)
                };
                let s3 = if use_f1 {
                    gauss_blur_boxes(base, w, sh, ((r3 * r3 + r3) as f64 / 3.0).sqrt())
                } else {
                    box_blur(base, w, sh, r3)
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
        let mf = std::env::var("SF_MW_FLOOR")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.6);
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

// ---------- 调性映射 (S 版) ----------

pub const TONE_BG_TARGET: f64 = 0.0111;
pub const TONE_BG_TARGET_STRONG: f64 = 0.020;
// v68.25 天空偏紫灰修正: 旧目标线性色比 R1.07/B1.52 经 gamma 指数
// 0.95/2.2 后显示 R/G=1.03、B/G=1.20 (Small Tree 实测 1.028/1.222),
// 而单张 0.857/1.095、Sequator 0.908/1.092 —— R、B 双高即紫灰。
// 新目标 0.84/1.30 对应背景显示约 0.93/1.12; Small Tree 天空框实测
// 由 1.028/1.222 修正到约 0.92/1.14 (单张 0.857/1.095、Sequator
// 0.908/1.092)。更激进的 0.78/1.22 在 Farm 场景把天空推过头成
// 青绿 (天空框 B/G 0.97, G 占优), 故取中间档兼顾两场景。
// 实现不用加性 sub 硬推新目标 (地面线性值远小于天空, 加性多扣
// 0.29*bgG 会把地面 R/B 扣到 0): sub 仍中和到旧目标, 再乘性增益
// gain=new/old 把整幅色比等比推向新目标, 地面/树冠比例同步移动
// 不压死。SF_TONE_RATIO_R=1.07 SF_TONE_RATIO_B=1.52 精确回旧口径。
// v68.29 天空色比自适应中性化 (第一梯队第 2 项): v68.27 四方实测
// 天空 B/G 我们 1.12-1.16 (SmallTree 1.162/FarmDrill 1.000/M45 1.117/
// NGC7000 1.164), Siril rgb_equal 约 1.02-1.07、Sequator 0.89-1.09
// (M45 品红 1.40 除外) —— 目标 1.30 线性 (显示 1.12, 再经 v68.27
// 饱和回补 1.12 外扩到约 1.15) 本身偏蓝, 是 B/G 偏高主因, 不是
// 中和没达成: 四组 sub 钳制均未触限, 背景锚点精确落在目标上。
// 但全局下调 B 目标会把绿光穹场景推得更绿 (v68.25 已实测 Farm
// 0.78/1.22 -> 天空 B/G 0.97 G 占优): FarmDrill 原始背景色比
// R/G=0.69/B/G=0.69 (红缺失型绿穹), 亮区 (光穹/银河) 因加性 sub
// 的亮度依赖性回落到场景色, 天空框实测 0.893/1.000、主体
// 0.866/0.866, Sequator 同组更绿 (0.866/0.887) —— 场景色不硬纠,
// 只把 R 目标抬高、B 目标不降, 让 G 不再独占最高。
// 故目标按原始背景色比分档对数插值: 正常档 0.88/1.16 (显示约
// 0.95/1.07, 饱和回补后约 0.94/1.09), 光穹档 0.95/1.34 (显示约
// 0.98/1.13)。光穹分 = 原始 R/G 从 0.85 到 0.70 的 smoothstep,
// 再乘 B/G 门 (原始 B/G>1.45 的蓝偏场景如手机 JPG 不算绿穹,
// 走正常档下调 B)。SmallTree 原始 0.84/1.06 分约 0.01 近正常档,
// NGC7000 1.02/1.01、M45 2.00/1.14 正常档, FarmDrill 满分光穹档。
// 前景不波及: sub 公式与 expo_old 不变, gain 本就天空限定
// (v68.26), fg=1 处逐像素与 v68.27 一致 (LC 参照中位微移除外)。
// SF_TONE_NEUT=0 精确回 v68.27 (0.84/1.30); SF_TONE_RATIO_R/B
// 显式设置仍覆盖自适应结果。
pub const TONE_RATIO_R: f64 = 0.88;
pub const TONE_RATIO_B: f64 = 1.16;
const TONE_RATIO_R_DOME: f64 = 0.95;
const TONE_RATIO_B_DOME: f64 = 1.34;
const TONE_RATIO_R_V27: f64 = 0.84;
const TONE_RATIO_B_V27: f64 = 1.30;
const TONE_RATIO_R_OLD: f64 = 1.07;
const TONE_RATIO_B_OLD: f64 = 1.52;

/// 原始背景色比 -> (目标 R/G, 目标 B/G, 光穹分 0..1)。纯函数供单测。
fn adaptive_tone_ratios(bgv: [f64; 3]) -> (f64, f64, f64) {
    if bgv[1] <= 0.0 {
        return (TONE_RATIO_R, TONE_RATIO_B, 0.0);
    }
    let r_raw = bgv[0] / bgv[1];
    let b_raw = bgv[2] / bgv[1];
    let smooth = |x: f64| {
        let t = x.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    // 红缺失 (绿穹/气辉) 且 B 本身不占优才算光穹场景
    let dome = smooth((0.85 - r_raw) / 0.15) * smooth((1.45 - b_raw) / 0.25);
    let lerp_log = |a: f64, b: f64| (a.ln() * (1.0 - dome) + b.ln() * dome).exp();
    (
        lerp_log(TONE_RATIO_R, TONE_RATIO_R_DOME),
        lerp_log(TONE_RATIO_B, TONE_RATIO_B_DOME),
        dome,
    )
}
// v3.1.1 渲染 (仅 mode 0/1): 枢轴亮度缩放 + 带通局部对比。
// 旧幂曲线把银河带/暗比从数据层 ~1.8 压到 _view 的 ~1.3
// (SEQUATOR_COMPARE §2.2 口径); 新做法保留旧曲线的基础渲染 (通道比
// 逐位不变, 背景色比不恶化), 再按枢轴曲线给出的目标亮度等比缩放:
// 黑点锚定在背景统计量的 TONE_BP_FRAC 处, 背景锚显示 TONE_BG_DISP,
// 枢轴指数 = 基础指数 * TONE_PIVOT_EMUL (局部斜率 ~0.49, 温和: 斜
// 率过陡会放大强增强数据在亮星周围的 pedestal, gates FIX3 环带
// 门)。带/暗比的主要提升来自全局参照局部对比: det = blur256(y) -
// 亮度网格中位 —— 银河带是 ~千 px 宽的均匀亮区, 只有全局参照能
// 把它与暗背景拉开; 亮星核/环带 pedestal (<=20px) 在 blur256 中
// 被摊薄到 ~0.1%, 流星线同理, 都不进 det, 不重蹈强档多尺度漏流
// 星的虚影。参数在 run7 真机线性数据上同口径调定 (REPORT §20)。
pub const TONE_BG_DISP: f64 = 70.0; // v68.27 天空锚 76->70 治灰 (旧值 SF_TONE_DISP=76; 前景锚见下)
// v68.27: 背景锚显示值天空/前景分开 (SF_TONE_DISP 同时设两侧,
// SF_TONE_DISP_FG 单独覆盖前景)。天空锚可下压治灰, 前景锚维持
// 76 保地面亮度。回 v68.26: SF_TONE_DISP=76。
pub const TONE_BG_DISP_FG: f64 = 76.0;
pub const TONE_BP_FRAC: f64 = 0.03; // v68.24: 0.15->0.03 地面/冠内不再压死 (旧值 SF_TONE_BP=0.15)
// v68.27 发灰修复: 黑点天空/前景分开。v68.24 为救地面把全图黑点抬到
// 背景 3%, 阴影段整段垫成灰 (五组实测天空 dark<16 占比全 0)。天空侧
// 收黑点治灰, 前景 (完整剪影因子) 维持低黑点保地面/冠内细节, 两条
// 枢轴曲线按 fg 因子逐像素混合。SF_TONE_BP 同时设两侧 (旧旋钮语义),
// SF_TONE_BP_SKY / SF_TONE_BP_FG 分别覆盖; 纯天空无 fg 平面时全图走
// 天空曲线。回 v68.26 口径: SF_TONE_BP=0.03。
pub const TONE_BP_SKY_FRAC: f64 = 0.12; // v68.27 扫描定版
pub const TONE_BP_FG_FRAC: f64 = 0.03;
pub const TONE_PIVOT_EMUL: f64 = 1.25; // v68.27 天空枢轴陡化 (旧 SF_TONE_PE=1)
pub const TONE_PIVOT_EMUL_FG: f64 = 1.0; // 前景维持 v68.26
// v68.27: mode1 饱和回补 (色度金字塔+成品平滑剥色后无一层补回,
// mode2 既有 1.15)。枢轴后、LC 前按亮度等比外扩, 默认只作用天空
// (前景近黑色度不放大, 防地面再变紫; SF_TONE_SAT_FG=1 全图)。
// SF_TONE_SAT=1 回 v68.26。
pub const TONE_SAT: f64 = 1.12; // v68.27 扫描定版
/// 深空调性档 (opt-in, spec tone_deepsky=1 / SF_TONE_DEEPSKY=1):
/// 弱星云只高出背景几个百分点, 标准档枢轴 (bp 0.12/disp 70/pe 1.25)
/// 把 +8% 的星云只抬 ~3 显示级, 远弱于 Siril autostretch 的近背景
/// 陡拉伸。深空档压背景锚、收黑点、陡枢轴、加大全局参照 LC 与饱和
/// 回补, 只作用天空曲线; 各参数仍可被既有 SF_TONE_*/SF_LC_* 覆盖。
/// 默认关: 地景/纯天空银河口径逐字节不变。
pub fn tone_deepsky() -> bool {
    std::env::var("SF_TONE_DEEPSKY").map(|v| v == "1").unwrap_or(false)
}
pub const TONE_DS_DISP: f64 = 62.0; // v68.34 asinh 档背景锚 (旧 58)
pub const TONE_DS_BP_SKY: f64 = 0.03;
pub const TONE_DS_PE: f64 = 1.55;
pub const TONE_DS_SAT: f64 = 1.18; // v68.34: 1.25->1.18 压亮星青/粉翼
pub const LC_DS_GAIN: f64 = 1.4; // v68.34: asinh 枢轴已陡, LC 2.4->1.4 防双抬/光晕
/// v68.34 深空 asinh 显示拉伸 (对齐 Siril autostretch 口径):
/// 旧幂枢轴在背景处斜率约 40 显示级/背景倍数, 星云 +11% 只抬
/// ~4 级 (+LC), 而 Siril autostretch 同口径斜率约 3 倍 (M45 线性
/// 星云超额我方 0.00041 vs Siril 0.00034、噪声绝对值相近, 差在
/// 显示斜率不在 SNR)。asinh 枢轴 y=disp+B*asinh((t-1)/s)
/// (t=1 为背景锚): B=14/s=0.21 时背景斜率约 67 级/倍数
/// (1.7x), +11% 星云抬 ~7 级, 高光 log 软压缩不爆星核,
/// t=0 约 30 级 (黑点靠 bp 与 LC 负向)。仅深空档天空曲线;
/// SF_DS_ASINH_B=0 精确回旧幂枢轴, B/S 可扫描覆盖。
/// B 定版 19->14 (asinh-tune 扫描, 用户判定收一点): M45 全量
/// 星云裁切 hp_mad 13.3->9.9 (Siril 13.5, 旧幂枢轴 7.0),
/// 星云-场背景差 29->22 级 (Siril 14, 旧 22), 星云 lap
/// 29.0->21.5 (旧 16.7) — 颗粒明显低于 Siril, 星云可见度
/// 保留旧档水平且纹理仍高于旧档; B=10/12 星云辉光与弱星
/// 显示突出度掉太多 (prom40 52/69 vs B14 77/B19 120),
/// B=16 颗粒 11.3 距 Siril 不够远。
/// v68.38 Siril 对齐定版 B=20 (用户 2026-12-21 拍板以 Siril
/// 为标准、颗粒接受升到 Siril 同档, B=14 判定作废): 同趟
/// 多档扫描 (含弱星 PSF 豁免) M45 星云裁切 B14 prom40 75/
/// hp 9.82/lap 21.2, B19 125/13.30/28.6, B22 311/15.38/33.1
/// (prom40 陡升含颗粒峰), Siril 172/13.51/33.4; B20 内插
/// prom40 约 170、hp 约 14.0 与 Siril 同档。M42 侧 B 升须
/// 同步收 k (见 ds_bg_sub_k 钳 0.50) 防核心过冲。地景档
/// 不走 asinh (tone_deepsky 关), 不受影响。
/// v68.42 M45 线定版 B=21 (原 20): cubic warp + 色度增益弱化
/// + 显示域频带再平衡 (ds_grain/pxboost) 组合全量实测
/// B19: hp11.94/lap30.53/prom40 136 (过收), B21:
/// hp13.18/lap33.64/prom40 182, 对 Siril 13.51/33.38/172
/// 三项达标; 紫晕 0.2px/星 (Siril 4.8)。SF_DS_ASINH_B 可覆盖
/// (回旧组合须另行 env 回退 grain/pxboost/色度表/cubic)。
pub const TONE_DS_ASINH_B: f64 = 21.0;
pub const TONE_DS_ASINH_S: f64 = 0.21;
pub fn ds_asinh_pivot(t: f64, disp: f64, b: f64, s: f64) -> f64 {
    (disp + b * ((t - 1.0) / s.max(1e-6)).asinh()).clamp(0.0, 255.0)
}

/// HDR 高光滚降: 枢轴 LUT 定义域 ul∈[0,4], lut_eval 在 ul>=4 直接
/// 返回 255 —— 非 HDR 时星核本就削顶无碍, HDR 短曝恢复的辐亮度
/// (线性可达数倍满量程) 会在 ul=4 处阶跃到纯白、纹理全失。
/// HDR 生效时 LUT 改按 ul∈[0,16] 建表 (求值 ul/4), 且 240 以上
/// 指数软钳到 255: 240 以下与原曲线逐值同 (仅 LUT 插值步距 ×4),
/// 以上单调压缩保留高光纹理层次。HDR 关时 plut_scale=1 逐字节不变。
pub const HDR_PLUT_EXT: f64 = 4.0;
pub fn hdr_soft_cap(y: f64) -> f64 {
    if y <= 240.0 { y } else { 255.0 - 15.0 * (-(y - 240.0) / 15.0).exp() }
}
pub const LC_DS_CAP_HI: f64 = 40.0;
pub const LC_DS_CAP_LO: f64 = 14.0;
/// 全局参照局部对比: 局部背景盒模糊半径 (px)。
const LC_G_RADIUS: i32 = 256;
/// 细节限幅 (显示单位): 正向 (亮带) 与负向 (暗角防压死) 不对称。
const LC_G_CAP_HI: f32 = 24.0; // v68.24 (旧 30, SF_LC_CAP_HI)
const LC_G_CAP_LO: f32 = 8.0; // v68.27: 负向改天空限定后放宽 2->8 (旧 SF_LC_CAP_LO=2 + SF_LC_NEG_FG=0)
/// 全局参照局部对比增益。
const LC_G_GAIN: f64 = 1.6; // v68.27: 1.0->1.6 补中段对比 (旧 SF_LC_GAIN=1)

pub fn lut_eval(lut: &[f32], v: f64) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    if v >= 4.0 {
        return 255.0;
    }
    let pos = v * 2048.0;
    let i0 = pos as i32;
    let fr = pos - i0 as f64;
    (lut[i0 as usize] as f64 * (1.0 - fr) + lut[(i0 + 1) as usize] as f64 * fr) as f32
}

/// 高光保色 (v2.0.2): max v > 1 时走亮度比值式 + 向白去饱和。
pub fn tone_pixel(lut: &[f32], exponent: f64, v: [f64; 3], out: &mut [f32; 3]) {
    let mx = v[0].max(v[1]).max(v[2]);
    if mx <= 1.0 {
        for c in 0..3 {
            out[c] = lut_eval(lut, v[c]);
        }
        return;
    }
    let y = 0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2];
    let gy = lut_eval(lut, y) as f64;
    if y <= 0.0 {
        *out = [0.0; 3];
        return;
    }
    let mut omax = 0f64;
    for c in 0..3 {
        out[c] = (gy * (v[c].max(0.0) / y).powf(exponent)) as f32;
        if out[c] as f64 > omax {
            omax = out[c] as f64;
        }
    }
    if omax > 255.0 {
        let t = ((omax - 255.0) / 96.0).min(1.0);
        let f = 0.75 * t;
        for c in 0..3 {
            out[c] = (out[c] as f64 + (gy - out[c] as f64) * f) as f32;
        }
    }
}

/// toneMapS: 线性 FP32 三平面 -> ARGB U32 平面 (条带化, unsharp 半径 2)。
/// v3.1.6 线四: 条带并行调度 (与 MW band_fn 同模式): 每条带调用
/// f(条带序号), 结果按序号定序收集; threads<=1 时串行同路径。
/// 前提: f 只读共享状态、只写本条带行 — 每条带的算术与串行逐字
/// 相同, 产物逐字节等值。错误按条带序取首个 (与串行首错语义同)。
fn strip_par<T: Send>(
    n_strips: usize,
    threads: usize,
    f: &(dyn Fn(usize) -> PRes<T> + Sync),
) -> PRes<Vec<T>> {
    if threads <= 1 || n_strips <= 1 {
        let mut out = Vec::with_capacity(n_strips);
        for i in 0..n_strips {
            out.push(f(i)?);
        }
        return Ok(out);
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<PRes<T>>>> =
        (0..n_strips).map(|_| std::sync::Mutex::new(None)).collect();
    let next_ref = &next;
    let slots_ref = &slots;
    std::thread::scope(|sc| {
        for _ in 0..threads.min(n_strips) {
            sc.spawn(move || loop {
                let i = next_ref.fetch_add(1, Ordering::Relaxed);
                if i >= n_strips {
                    break;
                }
                *slots_ref[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(f(i));
            });
        }
    });
    let mut out = Vec::with_capacity(n_strips);
    for s in slots {
        match s.into_inner().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(v)) => out.push(v),
            Some(Err(e)) => return Err(e),
            None => return Err("strip job missing".to_string()),
        }
    }
    Ok(out)
}

pub fn tone_map_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    w: i32,
    h: i32,
    mode: i32,
    threads: usize,
) -> PRes<()> {
    tone_map16_s(st, p_img, p_argb, w, h, mode, threads, None)
}

/// 把色度降噪对 8 位成品的改动同步到 16 位成品, 使两者观感一致。
pub fn apply_chroma16(st: &mut BandStore, p_argb: i32, disp: [i32; 3], w: i32, h: i32) -> PRes<()> {
    for y0 in (0..h).step_by(128) {
        let rows = 128.min(h - y0);
        let argb = band_i(st, p_argb, w, y0, rows)?;
        for c in 0..3 {
            let mut v = vec![0u16; (rows * w) as usize];
            st.read_band_h(disp[c], y0, &mut v, rows).map_err(|e| e.to_string())?;
            for (j, px) in v.iter_mut().enumerate() {
                let (x, y) = (j % w as usize, y0 as usize + j / w as usize);
                let dith = (BAYER8[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
                let raw = clamp255((*px as f64 / 257.0 + dith).floor() as i32) as i32;
                let smooth = ((argb[j] as u32 >> (16 - 8 * c)) & 0xFF) as i32;
                *px = (*px as i32 + (smooth - raw) * 257).clamp(0, 65535) as u16;
            }
            st.write_band_h(disp[c], y0, &v, rows).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn tone_map16_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    w: i32,
    h: i32,
    mode: i32,
    threads: usize, // v3.1.6 线四: 条带并行 worker 数 (1 = 串行同路径)
    disp16: Option<[i32; 3]>,
) -> PRes<()> {
    tone_map16_k(st, p_img, p_argb, w, h, mode, threads, disp16, 1.0, -1, -1, false)
}

/// v68.34 已成像输入弱中性化增益 (纯函数): 手机 JPG 已成像路径
/// 此前只做 sRGB 编码, 机内白平衡的极端蓝偏 (镇安天空显示
/// B/G 1.48-1.56、单张 1.71) 原样保留。仅极端蓝偏触发
/// (显示 B/G>1.32 或 R/G<0.80), 向 R/G 0.92 / B/G 1.20 弱
/// 收缩 (strength 对数插值, 默认 0.6, 增益封顶 R<=1.16/
/// B>=0.80), 不全中性化以保留夜空蓝意。非极端场景增益恒 1
/// 逐字节不变; SF_JPG_NEUT=0 关 (精确回旧), spec jpg_neut
/// 同义。RAW/DNG 调性通路不走这里, 其锚不受影响。
pub fn jpg_neut_gains(bg_disp: [f64; 3], strength: f64) -> [f64; 3] {
    if strength <= 0.0 || bg_disp[1] <= 1e-6 {
        return [1.0; 3];
    }
    let (rg, bg) = (bg_disp[0] / bg_disp[1], bg_disp[2] / bg_disp[1]);
    if bg <= 1.32 && rg >= 0.80 {
        return [1.0; 3];
    }
    let st = strength.clamp(0.0, 1.0);
    let gr = (st * (0.92 / rg.max(1e-6)).ln()).exp().clamp(1.0, 1.16);
    let gb = (st * (1.20 / bg.max(1e-6)).ln()).exp().clamp(0.80, 1.0);
    [gr, 1.0, gb]
}

/// 已成像输入 (JPG/PNG 等) 的输出: sRGB 编码 + 极端蓝偏弱
/// 中性化 (见 jpg_neut_gains; p_fg_full>=0 时天空全量、前景
/// 30% 渐隐, 保地面灯光色)。不自动曝光、不加调性。
pub fn encode_srgb_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    w: i32,
    h: i32,
    disp16: Option<[i32; 3]>,
    p_fg_full: i32,
) -> PRes<()> {
    let enc = |v: f32| -> f32 {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    let neut = std::env::var("SF_JPG_NEUT")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.6);
    let gains = if neut > 0.0 {
        match estimate_background_s(st, p_img, w, h)? {
            Some(bgv) => jpg_neut_gains(
                [enc(bgv[0] as f32) as f64, enc(bgv[1] as f32) as f64, enc(bgv[2] as f32) as f64],
                neut,
            ),
            None => [1.0; 3],
        }
    } else {
        [1.0; 3]
    };
    if std::env::var("SF_DEBUG").is_ok() && gains != [1.0; 3] {
        eprintln!("[jpg-neut] gains={:?} strength={:.2}", gains, neut);
    }
    const STRIP: i32 = 256;
    for y0 in (0..h).step_by(STRIP as usize) {
        let rows = STRIP.min(h - y0);
        let fg = if gains != [1.0; 3] && p_fg_full >= 0 {
            band_f(st, p_fg_full, w, y0, rows)?
        } else {
            Vec::new()
        };
        let mut c8 = [vec![0i32; (rows * w) as usize], vec![0i32; (rows * w) as usize], vec![0i32; (rows * w) as usize]];
        for c in 0..3 {
            let band = band_f(st, p_img[c], w, y0, rows)?;
            let s: Vec<f32> = band
                .iter()
                .enumerate()
                .map(|(j, &v)| {
                    let e = enc(v);
                    if gains[c] == 1.0 {
                        e
                    } else {
                        let sky_w = if fg.len() == band.len() {
                            0.3 + 0.7 * (1.0 - fg[j].clamp(0.0, 1.0) as f64)
                        } else {
                            1.0
                        };
                        let g = 1.0 + (gains[c] - 1.0) * sky_w;
                        (e as f64 * g).clamp(0.0, 1.0) as f32
                    }
                })
                .collect();
            for (o, &v) in c8[c].iter_mut().zip(&s) {
                *o = (v * 255.0 + 0.5) as i32;
            }
            if let Some(d) = disp16 {
                let v16: Vec<u16> = s.iter().map(|&v| (v * 65535.0 + 0.5) as u16).collect();
                st.write_band_h(d[c], y0, &v16, rows).map_err(|e| e.to_string())?;
            }
        }
        let out: Vec<i32> = (0..(rows * w) as usize).map(|i| pack_argb(c8[0][i], c8[1][i], c8[2][i])).collect();
        st.write_band_i(p_argb, y0, &out, rows)?;
        crate::progress::check();
    }
    Ok(())
}

/// 同 `tone_map16_s`; `sky_keep` < 1 时按压低天光前的背景定曝光。
#[allow(clippy::too_many_arguments)]
pub fn tone_map16_k(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    w: i32,
    h: i32,
    mode: i32,
    threads: usize,
    disp16: Option<[i32; 3]>,
    sky_keep: f64,
    p_fg: i32, // >=0: 天空侧前景因子 (v68.23: LC 模糊不含前景)
    p_fg_full: i32, // >=0: 完整前景因子; v68.26 色比增益只作用天空
    hdr_tone: bool, // HDR 生效: 枢轴 LUT 扩域 + 高光软滚降 (见 HDR_PLUT_EXT)
) -> PRes<()> {
    let plut_scale = if hdr_tone { HDR_PLUT_EXT } else { 1.0 };
    // drizzle 网格宽×倍数: tone 条带瞬时内存封顶 (线程<=2;
    // 产物与线程数无关, strip_par 逐字节等值)。
    let threads = if grid_scale() > 1.0 { threads.min(2) } else { threads };
    let mut bg = estimate_background_s(st, p_img, w, h)?;
    // v68.32 SPCC: 线性星色增益 (默认 1/1/1 零影响)。只在 mode1
    // 与色比增益同路 (天空限定, 前景不波及, v68.26 教训)。
    let spcc_gain = [
        std::env::var("SF_SPCC_GAIN_R").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0),
        1.0,
        std::env::var("SF_SPCC_GAIN_B").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0),
    ];
    let bg_raw = bg; // 自适应色比目标按原始背景判 (光穹检测不受 SPCC 影响)
    if mode == 1 && spcc_gain != [1.0, 1.0, 1.0] {
        if let Some(bgv) = bg {
            bg = Some([bgv[0] * spcc_gain[0], bgv[1], bgv[2] * spcc_gain[2]]);
        }
    }
    let mut sub = [0f64; 3];
    let mut sub_fg = [0f64; 3]; // SPCC 时前景保持旧口径 sub (天空限定)
    // v68.37 深空背景扣除用: 旧色比目标 (扣除量按此比例分通道)
    let mut ds_target_old: Option<[f64; 3]> = None;
    // v68.25: 色比增益 (仅 mode1; 见 TONE_RATIO_R 注释)
    let mut gain = [1f64; 3];
    if mode == 1 {
        if let Some(bgv) = bg {
            let envf = |k: &str, d: f64| {
                std::env::var(k).ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(d)
            };
            // v68.29: 自适应目标 (见 adaptive_tone_ratios); SF_TONE_NEUT
            // 0..1 在 v68.27 目标与自适应目标间对数插值, =0 精确回旧。
            let (ad_r, ad_b, dome) = adaptive_tone_ratios(bg_raw.unwrap_or(bgv));
            let neut = envf("SF_TONE_NEUT", 1.0).clamp(0.0, 1.0);
            let blend = |old: f64, new: f64| {
                // 端点取原值本身, 保证 NEUT=0 与 v68.27 逐字节一致
                // (exp(ln(x)) 有 1ulp 误差), NEUT=1 同理。
                if neut <= 0.0 {
                    old
                } else if neut >= 1.0 {
                    new
                } else {
                    (old.ln() * (1.0 - neut) + new.ln() * neut).exp()
                }
            };
            let mut ratio_r = envf("SF_TONE_RATIO_R", blend(TONE_RATIO_R_V27, ad_r));
            let mut ratio_b = envf("SF_TONE_RATIO_B", blend(TONE_RATIO_B_V27, ad_b));
            // v68.40 C线③: SPCC 增益吸收分工改法。现状数学上星体
            // 超额 (v-bg) 已全量乘增益、背景锚逐值不变 (设计如此),
            // 未饱和星孔径色比位移实测 +8.9% ≈ 增益 +9.9% 的九成;
            // 亮像素位移仅 +1.6% 主因饱和白核+hidesat+背景台座稀释
            // 指标口径, 非增益未生效。仍让归一锚随增益走 alpha 份
            // (天空辉光色同为通道增益作用对象, 物理上应随行),
            // 使成片整体星色/天色位移更接近增益全量。alpha 默认
            // 0.5 (仅 SPCC 增益 !=1 时生效, SPCC 关逐字节不变),
            // SF_SPCC_DISP_COMP=0 精确回旧分工, =1 锚全量随行。
            if spcc_gain != [1.0, 1.0, 1.0] {
                let comp = envf("SF_SPCC_DISP_COMP", 0.5).clamp(0.0, 1.0);
                if comp > 0.0 {
                    ratio_r *= spcc_gain[0].powf(comp);
                    ratio_b *= spcc_gain[2].powf(comp);
                }
            }
            if std::env::var("SF_DEBUG").is_ok() {
                eprintln!(
                    "[tone-neut] bgv={:?} raw_rg={:.3} raw_bg={:.3} dome={:.3} neut={:.2} ratio={:.3}/{:.3}",
                    bgv,
                    bgv[0] / bgv[1].max(1e-12),
                    bgv[2] / bgv[1].max(1e-12),
                    dome,
                    neut,
                    ratio_r,
                    ratio_b
                );
            }
            let target_old = [bgv[1] * TONE_RATIO_R_OLD, bgv[1], bgv[1] * TONE_RATIO_B_OLD];
            ds_target_old = Some(target_old);
            let bgv_raw = bg_raw.unwrap_or(bgv);
            for c in 0..3 {
                // SPCC 缩放域的 sub 换回原始像素域 (见 spcc_gain 注释);
                // 前景 sub 用原始 bg 算, 与 SPCC 关时逐值相同。
                sub[c] = clamp_d(bgv[c] - target_old[c], -0.65 * bgv[c].abs(), 0.90 * bgv[c].abs())
                    / spcc_gain[c];
                sub_fg[c] = clamp_d(
                    bgv_raw[c] - target_old[c],
                    -0.65 * bgv_raw[c].abs(),
                    0.90 * bgv_raw[c].abs(),
                );
            }
            gain = [
                ratio_r / TONE_RATIO_R_OLD * spcc_gain[0],
                1.0,
                ratio_b / TONE_RATIO_B_OLD * spcc_gain[2],
            ];
            bg = Some([bgv[1] * ratio_r, bgv[1], bgv[1] * ratio_b]);
        }
    }
    // v68.26: 前景曝光参照 (旧色比目标亮度)。色比增益改天空限定后,
    // 前景 expo 须同步回旧口径, 否则 bg_lum 变小使 expo 抬升、
    // 近黑前景色度被枢轴/平移放大 (地面 B/G 1.185->1.250 变紫主因)。
    let bg_lum_old = if mode == 1 && gain != [1.0, 1.0, 1.0] {
        bg.map(|b| {
            let g = b[1];
            0.299 * g * TONE_RATIO_R_OLD + 0.587 * g + 0.114 * g * TONE_RATIO_B_OLD
        })
    } else {
        None
    };
    let mut bg_lum = bg.map_or(0.015, |b| 0.299 * b[0] + 0.587 * b[1] + 0.114 * b[2]);
    if bg_lum <= 0.0 {
        bg_lum = 0.015;
    }
    let anchor = if mode == 2 { TONE_BG_TARGET_STRONG } else { TONE_BG_TARGET };
    let expo0 = if sky_keep > 0.0 && sky_keep < 1.0 { anchor * sky_keep / bg_lum } else { anchor / bg_lum };
    let expo_old = match bg_lum_old {
        Some(bl) if bl > 0.0 => {
            if sky_keep > 0.0 && sky_keep < 1.0 { anchor * sky_keep / bl } else { anchor / bl }
        }
        _ => expo0,
    };
    // v68.37 深空背景扣除 (仅深空档+自然增强): 亮天空组星云超额
    // 只占总背景 15-19% (M42), 枢轴 t=v/bg 把纹理压在锚点附近
    // (core-field 显示差 32 级 vs Siril 63 级; Siril 堆栈归一化
    // 等效扣除约 70% 天空背景)。扣除 k 倍背景并同步放大 expo:
    // ul' = (ul - k*anchor)/(1-k), 背景锚不变、超额斜率放大
    // 1/(1-k)。k 由相对噪声自适应 (ds_bg_sub_k), 暗天空组
    // (M45) k=0 逐字节不变; 前景 sub_fg/expo_old 不动。
    // SF_DS_BG_SUB=0 关 (逐字节回 v68.32 锚)。
    let mut expo = expo0;
    let mut ds_k = 0.0f64;
    let sub_base = sub; // v68.44 穹顶 B/k 再平衡时重算 sub 用
    if mode == 1 && tone_deepsky() {
        if let (Some(target_old), Some(bgv_raw)) = (ds_target_old, bg_raw) {
            let bg_lum_raw = 0.299 * bgv_raw[0] + 0.587 * bgv_raw[1] + 0.114 * bgv_raw[2];
            let rel = estimate_rel_noise_s(st, p_img, w, h, bg_lum_raw)?;
            let k = ds_bg_sub_k(rel);
            ds_k = k;
            if std::env::var("SF_DEBUG").is_ok() {
                eprintln!("[ds-bg-sub] rel_noise={:?} k={:.3}", rel, k);
            }
            if k > 0.0 {
                for c in 0..3 {
                    sub[c] += k * target_old[c] / spcc_gain[c];
                }
                expo = expo0 / (1.0 - k);
            }
        }
    }
    let exponent = if mode == 2 {
        0.8 / 2.2
    } else if mode == 1 {
        0.95 / 2.2
    } else {
        1.0 / 2.2
    };
    let mut lut = vec![0f32; 8193];
    for i in 0..=8192usize {
        let v = i as f64 / 2048.0;
        lut[i] = (255.0 * v.min(1.0).powf(exponent)) as f32;
    }
    // v3.1.1 枢轴 LUT (仅 mode 0/1): 输入为曝光后线性亮度 u, 输出目标
    // 显示亮度; u <= anchor*TONE_BP_FRAC 归黑, u = anchor 时 TONE_BG_DISP。
    // v68.27: 天空/前景两条曲线 (黑点不同), tone_strip 按 fg 混合。
    let mut plut = vec![0f32; 8193];
    let mut plut_fg = vec![0f32; 8193];
    let envf = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let tone_sat = envf("SF_TONE_SAT", if tone_deepsky() { TONE_DS_SAT } else { TONE_SAT });
    // v68.39 品红副作用: ds_bg_sub 扣除 k 背景后超额斜率放大
    // 1/(1-k), 星云色度同步放大, 再叠 tone_sat=1.18 饱和回补,
    // M42 core 品红 px 0->213 (Siril 0, 同像素 Siril G 占优)。
    // k>0 时饱和回补超出 1 的部分按 (1-SF_DS_TEX_SAT_K*k) 收敛
    // (默认系数 0.65, k=0.6 时 1.18->1.11); 显式 SF_TONE_SAT
    // 覆盖不收敛, SF_DS_TEX=0/SF_DS_TEX_SAT=0 回旧。
    let mut tone_sat = if ds_k > 0.0
        && ds_tex_part("SF_DS_TEX_SAT")
        && std::env::var("SF_TONE_SAT").is_err()
    {
        let coeff = envf("SF_DS_TEX_SAT_K", 1.0).clamp(0.0, 1.5); // v68.39 消融 sat100: 1.18->1.0 品红 45->1px lap 不变
        1.0 + (tone_sat - 1.0) * (1.0 - coeff * ds_k).max(0.0)
    } else {
        tone_sat
    };
    if std::env::var("SF_DEBUG").is_ok() {
        eprintln!("[ds-tex] ds_k={:.3} tone_sat={:.4} ds_tex={}", ds_k, tone_sat, ds_tex());
    }
    let tone_sat_fg = std::env::var("SF_TONE_SAT_FG").map(|v| v == "1").unwrap_or(false);
    // v68.44 穹顶再平衡重建天空 plut 用 (mode!=2 时在下方赋值)
    set_ds_dome_g(0.0); // v68.46: 每渲染重置, 穹顶门算出后写入
    let mut ds_b_eff = 0.0f64;
    let mut ds_s_eff = TONE_DS_ASINH_S;
    let mut disp_eff = TONE_DS_DISP;
    let mut bp_sky_eff = TONE_DS_BP_SKY;
    let mut pe_eff = exponent;
    if mode != 2 {
        // v68.24 细节/调性: 枢轴参数可经环境变量覆盖做 A/B (默认=常量,
        // SF_TONE_DISP/SF_TONE_BP/SF_TONE_PE; 旧口径回退见 REPORT)。
        let disp_both = std::env::var("SF_TONE_DISP").ok().and_then(|v| v.parse::<f64>().ok());
        let disp = disp_both.unwrap_or(if tone_deepsky() { TONE_DS_DISP } else { TONE_BG_DISP });
        let disp_fg = envf("SF_TONE_DISP_FG", disp_both.unwrap_or(TONE_BG_DISP_FG));
        let bp_both = std::env::var("SF_TONE_BP").ok().and_then(|v| v.parse::<f64>().ok());
        let bp_sky = envf("SF_TONE_BP_SKY", bp_both.unwrap_or(if tone_deepsky() { TONE_DS_BP_SKY } else { TONE_BP_SKY_FRAC }));
        let bp_fg = envf("SF_TONE_BP_FG", bp_both.unwrap_or(TONE_BP_FG_FRAC));
        let pe = exponent * envf("SF_TONE_PE", if tone_deepsky() { TONE_DS_PE } else { TONE_PIVOT_EMUL });
        // 前景曲线指数独立 (默认 1.0 = v68.26): 天空陡化治灰不连带
        // 压暗地面。SF_TONE_PE_FG 可覆盖。
        let pe_fg = exponent * envf("SF_TONE_PE_FG", TONE_PIVOT_EMUL_FG);
        // v68.34: 深空档天空曲线走 asinh (见 TONE_DS_ASINH_B);
        // 前景曲线与非深空档保持幂枢轴逐字节不变。
        let ds_b = if tone_deepsky() {
            // v68.46: 亮天空 B 21->23 (M42 纹理斜率; 穹顶增量亮天空
            // 同步 4g->2g, NGC 总 B 仍 25 不变)
            envf("SF_DS_ASINH_B", TONE_DS_ASINH_B + if ds_bright() { 2.0 } else { 0.0 })
        } else {
            0.0
        };
        let ds_s = envf("SF_DS_ASINH_S", TONE_DS_ASINH_S);
        ds_b_eff = ds_b;
        ds_s_eff = ds_s;
        disp_eff = disp;
        bp_sky_eff = bp_sky;
        pe_eff = pe;
        for (idx, (lut_out, bp_frac, pe_c, disp_c)) in [
            (&mut plut, bp_sky, pe, disp),
            (&mut plut_fg, bp_fg, pe_fg, disp_fg),
        ]
        .into_iter()
        .enumerate()
        {
            let u_bp = anchor * bp_frac;
            let denom = (anchor - u_bp).max(1e-9);
            for i in 0..=8192usize {
                let v = i as f64 / 2048.0 * plut_scale;
                let t = ((v - u_bp) / denom).max(0.0);
                let y = if idx == 0 && ds_b > 0.0 {
                    if hdr_tone {
                        disp_c + ds_b * ((t - 1.0) / ds_s.max(1e-6)).asinh()
                    } else {
                        ds_asinh_pivot(t, disp_c, ds_b, ds_s)
                    }
                } else if hdr_tone {
                    disp_c * t.powf(pe_c)
                } else {
                    (disp_c * t.powf(pe_c)).min(255.0)
                };
                lut_out[i] = if hdr_tone { hdr_soft_cap(y) } else { y } as f32;
            }
        }
    }
    // v68.27 诊断: SF_TONE_DUMP=<dir> 落调性参数与 fg 平面 (离线复刻
    // 扫描用, 与 SF_CHROMA_DUMP 同类; 默认关, 数值零影响)。
    if let Ok(dir) = std::env::var("SF_TONE_DUMP") {
        use std::io::Write;
        let _ = std::fs::create_dir_all(&dir);
        // 首写优先: 流星轨迹编辑的 alt 渲染会以 fg=-1 再调一次调性,
        // 不得覆盖主渲染的参数与 fg 平面。
        if !std::path::Path::new(&format!("{}/tone_params.txt", dir)).exists() {
        if let Ok(mut f) = std::fs::File::create(format!("{}/tone_params.txt", dir)) {
            let _ = writeln!(
                f,
                "w={}\nh={}\nmode={}\nsky_keep={:.17}\nbg={:?}\nsub={:?}\ngain={:?}\nexpo={:.17}\nexpo_old={:.17}\nanchor={:.17}\np_fg={}\np_fg_full={}",
                w, h, mode, sky_keep, bg, sub, gain, expo, expo_old, anchor, p_fg, p_fg_full
            );
        }
        for (plane, nm) in [(p_fg_full, "fg_full"), (p_fg, "fg_sky")] {
            if plane >= 0 {
                if let Ok(mut f) = std::fs::File::create(format!("{}/{}.f32", dir, nm)) {
                    for y0 in (0..h).step_by(512) {
                        let rows = 512.min(h - y0);
                        if let Ok(band) = band_f(st, plane, w, y0, rows) {
                            let bytes = unsafe {
                                std::slice::from_raw_parts(band.as_ptr() as *const u8, band.len() * 4)
                            };
                            let _ = f.write_all(bytes);
                        }
                    }
                }
            }
        }
        }
    }
    const STRIP: i32 = 256;
    // v3.1.1 全局参照局部对比需要参照亮度: mode 0/1 先跑一遍
    // (晕 2) 求枢轴后亮度的 64px 网格中位 (与背景估计同口径; 该统
    // 计量由天空主导, 在 MW 开/关两渲染间稳定, 不引入色比漂移),
    // 再跑主遍 (晕 LC_G_RADIUS)。
    let mut lc_med: Option<f64> = None;
    let mut lc_gain_scale = 1.0f64; // v68.44 穹顶门 (见 ds_dome_factor)
    if mode != 2 {
        const CELL: i32 = 64;
        let gw = w / CELL;
        let n_strips = ((h + STRIP - 1) / STRIP) as usize;
        let st_ref: &BandStore = st;
        // v3.1.6 线四: 条带并行 (逐字节等值 — 每条带只读 p_img、
        // 只产出本条带的格中位序列; 全局格序列按条带序拼接后排序
        // 取中位, 与串行同值)。
        let per_strip = strip_par(n_strips, threads, &|si: usize| -> PRes<Vec<f64>> {
            let y0 = (si as i32) * STRIP;
            let y1 = (y0 + STRIP).min(h);
            let sy0 = (y0 - 2).max(0);
            let sh = (y1 + 2).min(h) - sy0;
            let dch = tone_strip(st_ref, p_img, w, sy0, sh, mode, &sub, &sub_fg, &gain, expo, expo_old, &lut, exponent, &plut, &plut_fg, tone_sat, tone_sat_fg, None, -1, p_fg_full, 1.0, plut_scale)?;
            let rows = y1 - y0;
            let mut cells: Vec<f64> = Vec::new();
            let mut vals: Vec<f32> = Vec::with_capacity((CELL * CELL) as usize);
            // v68.23: 前景占多数的格不进 LC 参照中位 (树冠暗格拉低参照)
            let fg_band = if p_fg >= 0 {
                band_f(st_ref, p_fg, w, sy0, sh)?
            } else {
                Vec::new()
            };
            for cy in 0..(rows / CELL) {
                for cx in 0..gw {
                    if p_fg >= 0 {
                        let mut fg_sum = 0f32;
                        for yy in (0..CELL).step_by(8) {
                            let sbase = ((cy * CELL + yy + y0 - sy0) * w + cx * CELL) as usize;
                            for xx in (0..CELL as usize).step_by(8) {
                                fg_sum += fg_band[sbase + xx];
                            }
                        }
                        if fg_sum > 32.0 {
                            continue;
                        }
                    }
                    vals.clear();
                    for yy in 0..CELL {
                        let sbase = ((cy * CELL + yy + y0 - sy0) * w + cx * CELL) as usize;
                        for xx in 0..CELL as usize {
                            let j = sbase + xx;
                            vals.push(0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j]);
                        }
                    }
                    vals.sort_by(|a, b| a.total_cmp(b));
                    cells.push(vals[vals.len() / 2] as f64);
                }
            }
            Ok(cells)
        })?;
        let mut cells: Vec<f64> = Vec::new();
        for mut c in per_strip {
            cells.append(&mut c);
        }
        if !cells.is_empty() {
            cells.sort_by(|a, b| a.total_cmp(b));
            let med = cells[cells.len() / 2];
            if med >= 1.0 {
                lc_med = Some(med);
            }
            // v68.44 空间穹顶门: spread 大 = 宽域结构填满画幅,
            // LC 全局参照双重放大 (NGC7000), 收 LC 并 B/k 再平衡;
            // spread 小 (M45/M42) g=0 逐字节不变。lc_med 沿用
            // 再平衡前的值 (复刻差 <0.1 级)。
            if mode == 1 && tone_deepsky() {
                let p10 = cells[(cells.len() as f64 * 0.10) as usize];
                let p90 = cells[((cells.len() as f64 * 0.90) as usize).min(cells.len() - 1)];
                let spread = p90 - p10;
                let explicit = std::env::var("SF_LC_GAIN").is_ok()
                    || std::env::var("SF_DS_ASINH_B").is_ok()
                    || std::env::var("SF_DS_BG_SUB").is_ok()
                    || std::env::var("SF_DS_DOME").map(|v| v == "0").unwrap_or(false);
                // SF_DS_DOME_G=<0..1> 强制穹顶因子 (消融: 显式 B/k/LC 时保持穹顶再平衡)
                let g = match std::env::var("SF_DS_DOME_G").ok().and_then(|v| v.parse::<f64>().ok()) {
                    Some(gv) => gv.clamp(0.0, 1.0),
                    None => if explicit { 0.0 } else { ds_dome_factor(spread) },
                };
                set_ds_dome_g(g);
                if std::env::var("SF_DEBUG").is_ok() {
                    eprintln!(
                        "[ds-dome] cell_spread={:.1} p10={:.1} p90={:.1} g={:.3}",
                        spread, p10, p90, g
                    );
                }
                if g > 0.0 {
                    lc_gain_scale = 1.0 - 0.92 * g;
                    if ds_k >= 0.10 && ds_b_eff > 0.0 {
                        if let Some(target_old) = ds_target_old {
                            let k_eff = ds_k * (1.0 - 0.55 * g);
                            let b_eff = ds_b_eff + (if ds_bright() { 2.0 } else { 4.0 }) * g; // v68.46 见 ds_b
                            sub = sub_base;
                            for c in 0..3 {
                                sub[c] += k_eff * target_old[c] / spcc_gain[c];
                            }
                            expo = expo0 / (1.0 - k_eff);
                            // tone_sat 随 k_eff 重算 (同上方公式)
                            let sat_base = envf(
                                "SF_TONE_SAT",
                                if tone_deepsky() { TONE_DS_SAT } else { TONE_SAT },
                            );
                            tone_sat = if ds_tex_part("SF_DS_TEX_SAT")
                                && std::env::var("SF_TONE_SAT").is_err()
                            {
                                let coeff =
                                    envf("SF_DS_TEX_SAT_K", 1.0).clamp(0.0, 1.5);
                                1.0 + (sat_base - 1.0) * (1.0 - coeff * k_eff).max(0.0)
                            } else {
                                sat_base
                            };
                            // 重建天空 asinh plut (前景曲线不动)
                            let u_bp = anchor * bp_sky_eff;
                            let denom = (anchor - u_bp).max(1e-9);
                            for i in 0..=8192usize {
                                let v = i as f64 / 2048.0 * plut_scale;
                                let t = ((v - u_bp) / denom).max(0.0);
                                plut[i] = if hdr_tone {
                                    hdr_soft_cap(
                                        disp_eff
                                            + b_eff * ((t - 1.0) / ds_s_eff.max(1e-6)).asinh(),
                                    ) as f32
                                } else {
                                    ds_asinh_pivot(t, disp_eff, b_eff, ds_s_eff) as f32
                                };
                            }
                            let _ = pe_eff;
                            if std::env::var("SF_DEBUG").is_ok() {
                                eprintln!(
                                    "[ds-dome] lc_gain_scale={:.3} B {:.1}->{:.1} k {:.3}->{:.3} tone_sat={:.4}",
                                    lc_gain_scale, ds_b_eff, b_eff, ds_k, k_eff, tone_sat
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    let m_halo: i32 = if mode == 2 { 2 } else { LC_G_RADIUS };
    {
        let n_strips = ((h + STRIP - 1) / STRIP) as usize;
        let st_ref: &BandStore = st;
        // v3.1.6 线四: 主遍条带并行 (逐字节等值 — 每条带只读
        // p_img、只写 p_argb 本条带行)。
        strip_par(n_strips, threads, &|si: usize| -> PRes<()> {
            let y0 = (si as i32) * STRIP;
            let y1 = (y0 + STRIP).min(h);
            let sy0 = (y0 - m_halo).max(0);
            let sy1 = (y1 + m_halo).min(h);
            let sh = sy1 - sy0;
            let dch = tone_strip(st_ref, p_img, w, sy0, sh, mode, &sub, &sub_fg, &gain, expo, expo_old, &lut, exponent, &plut, &plut_fg, tone_sat, tone_sat_fg, lc_med, p_fg, p_fg_full, lc_gain_scale, plut_scale)?;
            let rows = y1 - y0;
            let mut out = vec![0i32; (rows * w) as usize];
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let sj = sbase + x;
                    let dith = (BAYER8[((y & 7) * 8) as usize + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
                    let rr = clamp255((dch[0][sj] as f64 + dith).floor() as i32);
                    let gg = clamp255((dch[1][sj] as f64 + dith).floor() as i32);
                    let bb = clamp255((dch[2][sj] as f64 + dith).floor() as i32);
                    out[base + x] = pack_argb(rr, gg, bb);
                }
            }
            st_ref.write_band_i(p_argb, y0, &out, rows)?;
            if let Some(d) = disp16 {
                let off = ((y0 - sy0) * w) as usize;
                for c in 0..3 {
                    let v: Vec<u16> = dch[c][off..off + out.len()]
                        .iter()
                        .map(|&x| (x * 257.0).round().clamp(0.0, 65535.0) as u16)
                        .collect();
                    st_ref.write_band_h(d[c], y0, &v, rows).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// 紫色修复②: 调性成品近黑去紫 (defringe 式, 只动显示值不动线性数据)。
///
/// 在 argb 成品域 (色度平滑之后) 实施: 实测在 tone_strip 的 dch 域
/// 实施时成品柱体只降约 1/4 (dch 域通道比与成品不一致), 故落点
/// 改为成品域, 参数按成品像素分布标定 (fix-none 产物模拟)。
/// 目标形态: R 与 B 同时显著高于 G (柱体 (72,33,83) min(R,B)/G=2.18,
/// 地平线紫带 (60,34,69) 比值 1.76); 天空 (66,70,74)/辉光带
/// (122,116,103) 比值 <1.1 不触发。门限: 比值 >=1.35 起、1.70 全
/// 强度; 超额 min(R,B)-G >=8 起、20 全强度; 亮度 <=85 全强度、
/// >=130 零强度 (亮星云/星点不受影响)。全强度保留 6% 超额。
/// 模拟标定 (Small Tree 成品): 全图触发 1.27%, 上空触发 0.16%、
/// 银河区 0.09%, 柱1 R-G/B-G +39/+50 -> +4/+5。
/// 单像素去紫强度 0..1 (门限见上)。
pub fn defringe_strength(r: f32, g: f32, b: f32) -> f32 {
    fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
    if g < 2.0 {
        return 0.0;
    }
    let ratio = r.min(b) / g;
    let excess = r.min(b) - g;
    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
    if ratio < 1.35 || excess < 8.0 || lum > 130.0 {
        return 0.0;
    }
    smoothstep(1.35, 1.70, ratio)
        * smoothstep(8.0, 20.0, excess)
        * (1.0 - smoothstep(85.0, 130.0, lum))
}

pub fn defringe_pixel(r: f32, g: f32, b: f32) -> (f32, f32) {
    let s = defringe_strength(r, g, b);
    if s <= 0.0 {
        return (r, b);
    }
    let k = 1.0 - 0.94 * s;
    (g + (r - g) * k, g + (b - g) * k)
}

pub fn defringe_argb_s(st: &mut BandStore, p_argb: i32, w: i32, h: i32) -> PRes<()> {
    // 强度场平滑: 逐像素判定使柱体/紫带呈盐椒斑点 (强度在相邻
    // 像素间跳变、个别像素漏触发)。实测孤立触发像素仅占触发量
    // 1.0%, 斑点来自强度抖动而非孤立点。取 s' = max(s, box3(s)):
    // 只补洞不削峰, 中位数值不回退; 离线模拟 (fix-carve9 成品)
    // 柱1 R-G 高频粗糙度 mean|lap| 5.66->4.35, 残余 R-G>15 占比
    // 2.67%->1.42%; 纯天空佳能触发面 0.051%->0.075% (mean|d|
    // 0.0041->0.0046)。纯 box3(s) 会削峰 (柱2 中位 +6/+7->+9/+13)
    // 故不用。
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let rows = y1 - y0;
        // 上下各 1 行晕, 供 3x3 模糊跨带一致。
        let sy0 = (y0 - 1).max(0);
        let sy1 = (y1 + 1).min(h);
        let sh = sy1 - sy0;
        let band = band_i(st, p_argb, w, sy0, sh)?;
        let mut s = vec![0f32; band.len()];
        for (j, px) in band.iter().enumerate() {
            s[j] = defringe_strength(
                argb_r(*px) as f32,
                argb_g(*px) as f32,
                argb_b(*px) as f32,
            );
        }
        let blurred = box_blur(&s, w, sh, 1);
        let top = (y0 - sy0) as usize;
        let wu = w as usize;
        let mut argb = band[top * wu..(top + rows as usize) * wu].to_vec();
        let mut dirty = false;
        for ly in 0..rows as usize {
            let src_row = (top + ly) * wu;
            for x in 0..wu {
                let j = src_row + x;
                let sv = s[j].max(blurred[j]);
                if sv <= 0.0 {
                    continue;
                }
                let px = argb[ly * wu + x];
                let (r, g, b) = (argb_r(px) as f32, argb_g(px) as f32, argb_b(px) as f32);
                let k = 1.0 - 0.94 * sv;
                let nr = g + (r - g) * k;
                let nb = g + (b - g) * k;
                if nr != r || nb != b {
                    argb[ly * wu + x] = pack_argb(
                        clamp255(nr.round() as i32),
                        g as i32,
                        clamp255(nb.round() as i32),
                    );
                    dirty = true;
                }
            }
        }
        if dirty {
            st.write_band_i(p_argb, y0, &argb, rows)?;
        }
    }
    Ok(())
}

/// v68.33 亮星高光去饱和 (显示域, 纯函数供单测): 亮星肩部通道
/// 饱和不一致 (G 先掉队) 形成品红/紫环, 饱和回补再外扩色度。
/// max>170 起按 ((max-170)/85)^1.5*0.88 向亮度混合; 另把品红孔
/// (R,B 高而 G 低) 的 G 向 min(R,B) 抬 55%。原型 (detail-audit
/// highlight_proto.py) 实测 M42 品红像素 1065->387、M45 1716->1039,
/// 改动像素 <0.35%。strength=0 时逐值不变。
pub fn highlight_desat_pixel(rgb: [f32; 3], strength: f32) -> [f32; 3] {
    highlight_desat_pixel_purple(rgb, strength, 0.0)
}

/// v68.40 C线①: 亮星淡紫晕定向去饱和。归因 (M45 25 颗亮星
/// 100% 同裁切): 线性翼部 R 超额平台 (r6-7 exc R/G 3.3-5.3,
/// Siril 线性翼 R/G 0.54 平坦), 显示肩部 r4-8 min(R,B)-G
/// 15-20 形成紫晕 56px/星 (Siril 4.8), 翼环带色度中位 31
/// (Siril 19)。旧 hidesat 在 mx 110-170 肩部 k 仅 0.02-0.18,
/// 够不到紫晕带。新增紫晕项: exc=min(R,B)-G 在 6..34 带内
/// (超额更大者为星云粉/品红孔, 由旧项与 hole 项处理, 本项
/// 渐隐退出防吃 Hα), mx 90..215, 向白点混合 k 上限 0.75
/// (8帧强度 1.0 紫晕 -21%, 全量等效 1.5 紫晕 56.3->31.5
/// px/星、翼色度 31->22, Siril 4.8/19; 故定版 0.75)。
/// 离线成品模拟: 紫晕 56.3->20.2px/星, 翼色度 31->19.7,
/// 星云裁切中位仅 G+1, 改动像素 0.65%。purple=0 时与旧式
/// 逐值一致 (SF_TONE_PURPLE_DESAT=0 回旧锚)。
pub fn highlight_desat_pixel_purple(rgb: [f32; 3], strength: f32, purple: f32) -> [f32; 3] {
    if strength <= 0.0 && purple <= 0.0 {
        return rgb;
    }
    let mx = rgb[0].max(rgb[1]).max(rgb[2]);
    // v68.34: 起点 150->110。残留淡青/粉翼在 max 110-170 肩部
    // (M45 翼部像素均值 B164/R139), 旧门 170 起混合完全够不到;
    // 110 起按 ((mx-110)/145)^1.5*0.88 向白点混合, 肩部只动
    // 数级、星核仍近白。SF_TONE_HIDESAT=0 关。
    let ss = |a: f32, b: f32, x: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let exc = rgb[0].min(rgb[2]) - rgb[1];
    let k_purple = if purple > 0.0 {
        0.75 * purple.clamp(0.0, 2.0)
            * ss(6.0, 16.0, exc)
            * (1.0 - ss(34.0, 55.0, exc))
            * ss(90.0, 120.0, mx)
            * (1.0 - ss(215.0, 245.0, mx))
    } else {
        0.0
    };
    if mx <= 110.0 && k_purple <= 0.0 {
        return rgb;
    }
    // 向 max (白点) 混合而非亮度: 削顶星核 (255,0,255) 亮度仅
    // 105, 向亮度混合会把星核压成暗灰甜甜圈 (M42 实测); 向 max
    // 混合星核转近白, 与 Siril/Sequator 圆白星一致。
    let t = ((mx - 110.0) / 145.0).clamp(0.0, 1.0);
    let k_base = t.powf(1.5) * 0.88 * strength.clamp(0.0, 1.0);
    let k = 1.0 - (1.0 - k_base) * (1.0 - k_purple.clamp(0.0, 0.9));
    let mut out = [
        rgb[0] + (mx - rgb[0]) * k,
        rgb[1] + (mx - rgb[1]) * k,
        rgb[2] + (mx - rgb[2]) * k,
    ];
    let hole = ((rgb[0].min(rgb[2]) - 150.0) / 80.0).clamp(0.0, 1.0) * strength.clamp(0.0, 1.0);
    if hole > 0.0 {
        let target = out[0].min(out[2]);
        if target > out[1] {
            out[1] += hole * 0.55 * (target - out[1]);
        }
    }
    [
        out[0].clamp(0.0, 255.0),
        out[1].clamp(0.0, 255.0),
        out[2].clamp(0.0, 255.0),
    ]
}

/// v68.42 M45 线②: 亮星紫晕 exc 上限 (成品域, 纯函数供单测)。
/// 归因 (v68.33 成品 25 颗亮星): 残留紫晕 16.4px/星的 exc
/// 中位仅 15、71% 在 12-16 (刚过 >12 判据), mx 中位 166;
/// tone 域紫晕去饱和 (kmax 0.75) 之后还要经 LC 等比回注与
/// chroma_smooth (Cb/Cr box5 全量替换) 再扩散, 残留 exc 被
/// 重新抬过判据线。成品域 (chroma/defringe 之后、disp16 同步
/// 之前) 直接把 exc=min(R,B)-G 封顶 cap (抬 G, 不动 R/B 与
/// 亮星峰值): mx 门 80-110 起、220-248 退 (星核白区不动),
/// exc 28-45 渐隐退出 (星云粉/Hα 不吃; 残留紫晕 exc p90=20)。离线成品模拟 cap=8:
/// 紫晕 16.4->0.4px/星 (Siril 4.8), 翼色度 17->16 (Siril
/// 19), 星云裁切中位/色比/品红不变, 改动像素 0.44%。
/// SF_TONE_PURPLE_CAP 覆盖 cap (默认 8, <=0 关回旧锚)。
pub fn purple_cap_pixel(rgb: [f32; 3], cap: f32) -> [f32; 3] {
    if cap <= 0.0 {
        return rgb;
    }
    let mx = rgb[0].max(rgb[1]).max(rgb[2]);
    let exc = rgb[0].min(rgb[2]) - rgb[1];
    if exc <= cap || mx <= 80.0 {
        return rgb;
    }
    let ss = |a: f32, b: f32, x: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let gate = ss(80.0, 110.0, mx) * (1.0 - ss(220.0, 248.0, mx)) * (1.0 - ss(28.0, 45.0, exc));
    if gate <= 0.0 {
        return rgb;
    }
    let mut out = rgb;
    out[1] = (rgb[1] + (exc - cap) * gate).clamp(0.0, 255.0);
    out
}

pub fn purple_cap_argb_s(st: &mut BandStore, p_argb: i32, w: i32, h: i32) -> PRes<()> {
    let cap = std::env::var("SF_TONE_PURPLE_CAP")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(8.0);
    if cap <= 0.0 {
        return Ok(());
    }
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut argb = band_i(st, p_argb, w, y0, rows)?;
        let mut dirty = false;
        for px in argb.iter_mut() {
            let (r, g, b) = (argb_r(*px) as f32, argb_g(*px) as f32, argb_b(*px) as f32);
            let o = purple_cap_pixel([r, g, b], cap);
            if o[1] != g {
                *px = pack_argb(r as i32, clamp255(o[1].round() as i32), b as i32);
                dirty = true;
            }
        }
        if dirty {
            st.write_band_i(p_argb, y0, &argb, rows)?;
        }
    }
    Ok(())
}

/// 可分离高斯模糊 (任意 sigma, 核半径 ceil(3σ), 边缘复制)。
fn gauss_blur_sigma(src: &[f32], w: i32, h: i32, sigma: f64) -> Vec<f32> {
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
    let (wu, hu) = (w as usize, h as usize);
    let mut tmp = vec![0f32; wu * hu];
    let mut dst = vec![0f32; wu * hu];
    for y in 0..hu {
        let base = y * wu;
        for x in 0..wu {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * src[base + clamp_idx(x as i32 + i, w) as usize] as f64;
            }
            tmp[base + x] = acc as f32;
        }
    }
    for x in 0..wu {
        for y in 0..hu {
            let mut acc = 0f64;
            for i in -rad..=rad {
                acc += k[(i + rad) as usize]
                    * tmp[clamp_idx(y as i32 + i, h) as usize * wu + x] as f64;
            }
            dst[y * wu + x] = acc as f32;
        }
    }
    dst
}

/// v68.42 M45 线①: 深空档中频颗粒收缩 (显示域, env 门控默认关)。
/// 频带归因 (v68.33 vs Siril 星云裁切): 像素带 MAD 同档
/// (8.71/8.52), 超额集中中频 g0.8-g1.6 (+25%) 与 g1.6-g3.2
/// (+53%) —— 双线性去马赛克+对齐重采样的相关噪声团, 非像素
/// 颗粒。只收缩亮度中频带 (g0.8-g3.2) 的 strength 份, PSF
/// 匹配滤波门 (同 purity_mf_gate) 保护星点/纹理, 三通道等量
/// 施加保色比/exc。SF_DS_GRAIN=<0..1> 开 (默认 0 逐字节回旧),
/// SF_DS_GRAIN_T0/T1 为 MF 门扫描旋钮。仅 tone_deepsky+mode1
/// 调用 (见 tone_strip), 地景档不受影响。
/// v68.42 频带再平衡: SF_DS_PXBOOST=<a> 另加像素带高频提升
/// a*(lum-g0.8) (补偿双线性去马赛克/重采样吃掉的像素尺度,
/// Siril RCD+Lanczos 保像素带故 lap/hp 比 2.47 vs 我方 2.09;
/// 现有 unsharp 在枢轴缩放之前, 亮度增量被枢轴归一基本抵消,
/// 实测改 amount 0.15/0.45 成品 lap/hp 不变)。默认 0。
fn ds_grain_strip(dch: &mut [Vec<f32>; 3], w: i32, sh: i32, strength: f32) {
    let sn = (w * sh) as usize;
    let mut lum = vec![0f32; sn];
    for j in 0..sn {
        lum[j] = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
    }
    let g_lo = gauss_blur_sigma(&lum, w, sh, gs(0.8));
    let g_hi = gauss_blur_sigma(&lum, w, sh, gs(3.2));
    let envf = |k: &str, d: f32| {
        std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(d)
    };
    let t0 = envf("SF_DS_GRAIN_T0", 1.5).max(0.0);
    let t1 = envf("SF_DS_GRAIN_T1", 2.5).max(t0 + 0.01);
    let gate = purity_mf_gate(&lum, w, sh, t0, t1);
    let pxboost = envf("SF_DS_PXBOOST", 0.0).clamp(0.0, 1.0);
    for j in 0..sn {
        let mid = g_lo[j] - g_hi[j];
        let dy = pxboost * (lum[j] - g_lo[j])
            - strength * (1.0 - (gate[j] * 1.5).min(1.0)) * mid;
        if dy != 0.0 {
            for c in 0..3 {
                dch[c][j] = (dch[c][j] + dy).clamp(0.0, 255.0);
            }
        }
    }
}

/// v68.33 亮度 unsharp 增量 (纯函数): 旧逐通道 unsharp 在亮星邻域
/// 各通道下冲量不同 (G 掉得最深) 形成黑芯月牙+品红环; 改亮度
/// 增量三通道等量施加 (保通道差/色相), 负增量钳制下限 under
/// (显示单位) 抑制黑环。SF_TONE_UNSHARP_LUM=0 回旧逐通道。
pub fn unsharp_lum_delta(lum: f32, blur: f32, amount: f32, under: f32) -> f32 {
    let d = amount * (lum - blur);
    if d < 0.0 {
        d.max(-under.abs())
    } else {
        d
    }
}

/// 构建一条带的显示通道 (基础渲染 + mode 分支处理 + 枢轴缩放 +
/// 可选全局参照局部对比)。lc_med = Some 时条带须带 >= LC_G_RADIUS
/// 的晕 (调用方保证)。
#[allow(clippy::too_many_arguments)]
fn tone_strip(
    st: &BandStore,
    p_img: [i32; 3],
    w: i32,
    sy0: i32,
    sh: i32,
    mode: i32,
    sub: &[f64; 3],
    sub_fg: &[f64; 3],
    gain: &[f64; 3],
    expo: f64,
    expo_old: f64,
    lut: &[f32],
    exponent: f64,
    plut: &[f32],
    plut_fg: &[f32],
    tone_sat: f64,
    tone_sat_fg: bool,
    lc_med: Option<f64>,
    p_fg: i32,
    p_fg_full: i32,
    lc_gain_scale: f64, // v68.44 穹顶门 LC 增益缩放 (1=旧口径)
    plut_scale: f64, // HDR 枢轴 LUT 扩域倍数 (1=旧口径)
) -> PRes<[Vec<f32>; 3]> {
    let sn = (sh * w) as usize;
    let mut dch: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // vch: 曝光后 (mode1 含背景中和) 的线性值, 三种模式都构建
    // (v3.1.1 枢轴缩放需要线性亮度; mode 2 不用但无害)。
    let mut vch: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // v68.26: 色比增益+曝光只作用天空, 前景 (完整剪影因子, 含地面)
    // 按 (1-fg) 渐隐回 v68.24 口径 (gain=1, expo_old)。
    // SF_TONE_GAIN_FG=0 回 v68.25 全图增益。
    // v68.27: fg 平面另供天空/前景双黑点混合与饱和天空限定; 任一
    // 机制需要时加载。gain_fg_on 单独判定, 关增益限定不连带关黑点。
    let gain_fg_on = mode == 1
        && std::env::var("SF_TONE_GAIN_FG").map(|v| v != "0").unwrap_or(true);
    let bp_split = plut != plut_fg;
    let sat_sky_only = tone_sat != 1.0 && !tone_sat_fg;
    // v68.27: LC 负向只作用天空 (地面 det 负偏大, 全图负向把地面
    // 压塌; SF_LC_NEG_FG=0 回 v68.26 全图负向)。
    let lc_neg_sky_only = std::env::var("SF_LC_NEG_FG").map(|v| v != "0").unwrap_or(true);
    let fg_full = if p_fg_full >= 0 && (gain_fg_on || bp_split || sat_sky_only || lc_neg_sky_only) {
        band_f(st, p_fg_full, w, sy0, sh)?
    } else {
        Vec::new()
    };
    for c in 0..3 {
        let band = band_f(st, p_img[c], w, sy0, sh)?;
        let mut d = vec![0f32; sn];
        for j in 0..sn {
            let sky_w = if gain_fg_on && fg_full.len() == sn {
                1.0 - fg_full[j].clamp(0.0, 1.0) as f64
            } else {
                1.0
            };
            let mut lin = band[j] as f64;
            if mode == 1 {
                // SPCC 开时 sub 天空/前景双口径按 sky_w 混合;
                // 关时 sub==sub_fg, 与旧式逐字节一致。
                let sub_eff = sub_fg[c] + (sub[c] - sub_fg[c]) * sky_w;
                lin = (lin - sub_eff).max(0.0);
            }
            let g_eff = 1.0 + (gain[c] - 1.0) * sky_w;
            let e_eff = expo_old + (expo - expo_old) * sky_w;
            d[j] = (lin * e_eff * g_eff) as f32;
        }
        vch[c] = d;
    }
    if mode == 0 {
        for c in 0..3 {
            let mut d = vec![0f32; sn];
            for j in 0..sn {
                d[j] = lut_eval(lut, vch[c][j] as f64);
            }
            dch[c] = d;
        }
    } else {
        for c in 0..3 {
            dch[c] = vec![0f32; sn];
        }
        let mut o3 = [0f32; 3];
        for j in 0..sn {
            let v3 = [vch[0][j] as f64, vch[1][j] as f64, vch[2][j] as f64];
            tone_pixel(lut, exponent, v3, &mut o3);
            dch[0][j] = o3[0];
            dch[1][j] = o3[1];
            dch[2][j] = o3[2];
        }
    }
    if mode == 1 {
        // v68.27 扫描旋钮: SF_TONE_UNSHARP (默认 0.30 = v68.26)。
        let unsharp = std::env::var("SF_TONE_UNSHARP")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.30);
        // v68.33: 亮度 unsharp + 下冲钳制 (见 unsharp_lum_delta);
        // SF_TONE_UNSHARP_LUM=0 回旧逐通道, SF_TONE_UNSHARP_UNDER
        // 为负增量上限 (显示单位, 默认 6)。
        if std::env::var("SF_TONE_UNSHARP_LUM").map(|v| v != "0").unwrap_or(true) {
            let under = std::env::var("SF_TONE_UNSHARP_UNDER")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(6.0);
            let mut lum = vec![0f32; sn];
            for j in 0..sn {
                lum[j] = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
            }
            let blur = box_blur(&lum, w, sh, gsi(2));
            for j in 0..sn {
                let d = unsharp_lum_delta(lum[j], blur[j], unsharp, under);
                if d != 0.0 {
                    for c in 0..3 {
                        dch[c][j] = (dch[c][j] + d).clamp(0.0, 255.0);
                    }
                }
            }
        } else {
            for c in 0..3 {
                unsharp_amt(&mut dch[c], w, sh, unsharp);
            }
        }
    } else if mode == 2 {
        for c in 0..3 {
            unsharp_amt(&mut dch[c], w, sh, 0.5);
        }
        for j in 0..sn {
            let lum = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
            for c in 0..3 {
                let v = lum + (dch[c][j] - lum) * 1.15;
                dch[c][j] = if v < 0.0 {
                    0.0
                } else if v > 255.0 {
                    255.0
                } else {
                    v
                };
            }
        }
    }
    if mode != 2 {
        apply_pivot_scale(&mut dch, &vch, plut, plut_fg, &fg_full, plut_scale);
        if mode == 1 && tone_sat != 1.0 {
            // v68.27 饱和回补: 枢轴后按亮度外扩色度; 默认天空限定
            // (fg 处渐隐回 1.0), SF_TONE_SAT_FG=1 全图。
            for j in 0..sn {
                let sky_w = if sat_sky_only && fg_full.len() == sn {
                    1.0 - fg_full[j].clamp(0.0, 1.0) as f64
                } else {
                    1.0
                };
                // v68.33 星点色度: 饱和回补对高亮点光源衰减;
                // v68.34 起点 170->120 (翼部 110-170 同步衰减,
                // 与高光去饱和新起点协同)。
                let mx = dch[0][j].max(dch[1][j]).max(dch[2][j]) as f64;
                let hi = ((mx - 120.0) / 110.0).clamp(0.0, 1.0);
                let s = 1.0 + (tone_sat - 1.0) * sky_w * (1.0 - hi);
                if s == 1.0 {
                    continue;
                }
                let lum = 0.299 * dch[0][j] as f64
                    + 0.587 * dch[1][j] as f64
                    + 0.114 * dch[2][j] as f64;
                for c in 0..3 {
                    dch[c][j] = (lum + (dch[c][j] as f64 - lum) * s).clamp(0.0, 255.0) as f32;
                }
            }
        }
        // v68.33 亮星高光去饱和: 饱和回补之后、LC 之前 (LC 为
        // 亮度比回注保色, 不会把品红环带回)。SF_TONE_HIDESAT=0 关,
        // 0..1 为强度。mode 0/1 都走 (地景亮星同病)。
        {
            let hidesat = std::env::var("SF_TONE_HIDESAT")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            // v68.40 C线①: 紫晕定向项 (默认 1, =0 精确回旧)。
            let purple = std::env::var("SF_TONE_PURPLE_DESAT")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(1.0)
                .clamp(0.0, 2.0);
            if hidesat > 0.0 || purple > 0.0 {
                for j in 0..sn {
                    if dch[0][j].max(dch[1][j]).max(dch[2][j]) > 90.0 {
                        let o = highlight_desat_pixel_purple(
                            [dch[0][j], dch[1][j], dch[2][j]],
                            hidesat,
                            purple,
                        );
                        dch[0][j] = o[0];
                        dch[1][j] = o[1];
                        dch[2][j] = o[2];
                    }
                }
            }
        }
        // v68.42 M45 线①: 深空档中频颗粒收缩 (默认关, 见
        // ds_grain_strip)。在紫晕去饱和之后、LC 之前: LC 等比
        // 回注保色, 不把中频噪声团带回。条带晕主遍 256px 足够
        // (核半径 <=10); lc_med 预遍晕 2px 的边缘误差只影响
        // 参照中位估计, 量级可忽略。
        if mode == 1 && tone_deepsky() {
            // v68.42 定版默认: grain 0.5 / pxboost 0.2 (env 显式
            // 给值覆盖, =0 回退该项)。
            // v68.34 合并交互: grain 按暗天空 M45 中频噪声团标定,
            // 亮天空 (M42/NGC7000) 中频是星云纹理信号——合并
            // 消融 SF_DS_GRAIN=0: M42 core lap 4.51->4.92、
            // hp 1.87->2.35 (M42 线定版同值)、field Y 不变。
            // 亮天空 grain 默认关, pxboost 保留; env 可强制开。
            let grain = std::env::var("SF_DS_GRAIN")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(if ds_bright() { 0.5 * ds_dome_g() } else { 0.38 }) // v68.46: 暗 0.5->0.38 (M45 prom25), 亮随穹顶 g 开 (NGC 颗粒, M42 g=0 不开)
                .clamp(0.0, 1.0);
            let pxboost = std::env::var("SF_DS_PXBOOST")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.2)
                .clamp(0.0, 1.0);
            if grain > 0.0 || pxboost > 0.0 {
                ds_grain_strip(&mut dch, w, sh, grain);
            }
        }
        // v68.33 地面近黑去紫 (显示域): 时序平均后近黑前景系统性
        // R/B>G 显形为紫斑 (SmallTree 地面紫像素 32-40%); 线性域
        // 色度收缩经调性枢轴放大后几乎无效 (实测紫像素不变),
        // 故在显示域对前景低亮度像素色度向亮度收缩。显示域原型
        // k=0.2 (0.55 会预占后续 defringe 触发而反升紫像素):
        // SmallTree 地面紫像素 39.5%->0.22%, sigma 1.27->1.08。
        // SF_FG_DESAT=1 关。
        if fg_full.len() == sn {
            let fk = std::env::var("SF_FG_DESAT")
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.2)
                .clamp(0.0, 1.0);
            if fk < 1.0 {
                for j in 0..sn {
                    let fg = fg_full[j].clamp(0.0, 1.0) as f64;
                    if fg <= 0.0 {
                        continue;
                    }
                    let lum = 0.299 * dch[0][j] as f64
                        + 0.587 * dch[1][j] as f64
                        + 0.114 * dch[2][j] as f64;
                    let fade = ((lum - 90.0) / 70.0).clamp(0.0, 1.0);
                    let k = 1.0 - (1.0 - fk) * fg * (1.0 - fade);
                    if k < 1.0 {
                        for c in 0..3 {
                            dch[c][j] =
                                (lum + (dch[c][j] as f64 - lum) * k).clamp(0.0, 255.0) as f32;
                        }
                    }
                }
            }
        }
        if let Some(med) = lc_med {
            // v68.23: LC 参照模糊排除前景剪影, 否则树冠把 blur256
            // 压低、det 负偏, 树冠周围天空被压出一圈软黑晕。
            let fg_w: Vec<f32> = if p_fg >= 0 {
                band_f(st, p_fg, w, sy0, sh)?
                    .iter()
                    .map(|&v| 1.0 - v.clamp(0.0, 1.0))
                    .collect()
            } else {
                Vec::new()
            };
            apply_global_contrast(
                &mut dch,
                w,
                sh,
                med,
                &fg_w,
                if lc_neg_sky_only { &fg_full } else { &[] },
                lc_gain_scale,
            );
        }
    }
    Ok(dch)
}

/// v3.1.1 枢轴亮度缩放 (仅 tone_map_s 的 mode 0/1): 目标亮度由枢轴
/// LUT 按曝光后线性亮度给出, 三通道按同一比例缩放 —— 通道比与基础
/// 渲染逐位一致, 背景色比不恶化; 近黑区 (旧亮度 <= 0.5) 改等量平移,
/// 避免比值放大噪声。
fn apply_pivot_scale(
    dch: &mut [Vec<f32>; 3],
    vch: &[Vec<f32>; 3],
    plut: &[f32],
    plut_fg: &[f32],
    fg_full: &[f32],
    plut_scale: f64,
) {
    let sn = dch[0].len();
    // v68.27: 双黑点时目标亮度按 fg 因子在天空/前景曲线间混合;
    // fg 缺席 (纯天空) 或两曲线相同时与旧单曲线逐位一致。
    let split = plut != plut_fg && fg_full.len() == sn;
    for j in 0..sn {
        let ul = 0.299 * vch[0][j] as f64 + 0.587 * vch[1][j] as f64 + 0.114 * vch[2][j] as f64;
        let y_new = if split {
            let f = fg_full[j].clamp(0.0, 1.0) as f64;
            lut_eval(plut, ul / plut_scale) as f64 * (1.0 - f)
                + lut_eval(plut_fg, ul / plut_scale) as f64 * f
        } else {
            lut_eval(plut, ul / plut_scale) as f64
        };
        let y_old = 0.299 * dch[0][j] as f64 + 0.587 * dch[1][j] as f64 + 0.114 * dch[2][j] as f64;
        if y_old > 0.5 {
            let mut s = y_new / y_old;
            if s > 1.0 {
                // 上限: 不把任何通道推过 255 —— 近白像素 (流星头) 的残
                // 余饱和度靠通道差维持, 均匀放大后逐通道钳位会把色差
                // 压没 (gates T8 色相检查); 已超 255 的像素保持原样。
                let m = dch[0][j].max(dch[1][j]).max(dch[2][j]) as f64;
                if m > 255.0 {
                    s = 1.0;
                } else if m > 0.0 {
                    s = s.min(255.0 / m);
                }
            }
            for c in 0..3 {
                dch[c][j] = (dch[c][j] as f64 * s).clamp(0.0, 255.0) as f32;
            }
        } else if y_new > 0.0 {
            let d = (y_new - y_old) as f32;
            for c in 0..3 {
                dch[c][j] = (dch[c][j] + d).clamp(0.0, 255.0);
            }
        }
    }
}

/// v3.1.1 全局参照局部对比 (仅 tone_map_s 的 mode 0/1): det =
/// blur256(y) - 亮度网格中位参照, 不对称限幅后按亮度比回注三通道
/// (保色、不引入色偏)。银河带 (~千 px 宽的均匀亮区) 在 blur256
/// 里完整保留、与全帧中位拉开 ~12 显示单位; 亮星核与环带
/// pedestal (<=20px) 在 blur256 中被摊薄 ~300 倍, 对 det 贡献
/// ~0.1%, 不被放大 (gates FIX3 环带门); 流星线同理, 不形成虚影。
fn apply_global_contrast(
    dch: &mut [Vec<f32>; 3],
    w: i32,
    h: i32,
    y_med: f64,
    fg_w: &[f32],
    fg_full: &[f32], // v68.27: 非空时负向 det 按 (1-fg) 渐隐 (只压天空)
    lc_gain_scale: f64, // v68.44 穹顶门 (见 ds_dome_factor)
) {
    // v68.24: LC 增益/限幅环境覆盖 (SF_LC_GAIN/SF_LC_CAP_HI/SF_LC_CAP_LO)
    let envf = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let ds = tone_deepsky();
    // v68.34 合并交互: 亮天空 LC 1.4->0.7 (M42 线, core 过冲
    // 主项 +34 级) 与穹顶门 lc_gain_scale (NGC 线, 满触发
    // x0.08) 相乘叠加; NGC 满触发合并增益 0.7*0.08=0.056
    // (NGC 线单独 0.112), LC 近关、差约 1 级, 回归实测核对。
    // v68.46: 亮天空 LC 0.7->0.45 (M42 core 过冲/prom40)
    let lc_gain = envf("SF_LC_GAIN", if ds && ds_bright() { 0.45 } else if ds { LC_DS_GAIN } else { LC_G_GAIN }) * lc_gain_scale;
    let lc_cap_hi = envf("SF_LC_CAP_HI", if ds { LC_DS_CAP_HI } else { LC_G_CAP_HI as f64 });
    let lc_cap_lo = envf("SF_LC_CAP_LO", if ds { LC_DS_CAP_LO } else { LC_G_CAP_LO as f64 });
    let sn = (w * h) as usize;
    let mut y = vec![0f32; sn];
    for j in 0..sn {
        y[j] = 0.299 * dch[0][j] + 0.587 * dch[1][j] + 0.114 * dch[2][j];
    }
    let yb = if fg_w.len() == sn {
        // 前景加权模糊: blur(y*w)/blur(w), 前景不进参照
        let yw: Vec<f32> = y.iter().zip(fg_w.iter()).map(|(&a, &b)| a * b).collect();
        let num = box_blur(&yw, w, h, LC_G_RADIUS);
        let den = box_blur(fg_w, w, h, LC_G_RADIUS);
        num.iter()
            .zip(den.iter())
            .map(|(&n, &d)| if d > 1e-4 { n / d } else { y_med as f32 })
            .collect::<Vec<f32>>()
    } else {
        box_blur(&y, w, h, LC_G_RADIUS)
    };
    for j in 0..sn {
        let mut det = (yb[j] as f64 - y_med).clamp(-lc_cap_lo, lc_cap_hi) as f32;
        if det < 0.0 && fg_full.len() == sn {
            det *= 1.0 - fg_full[j].clamp(0.0, 1.0);
        }
        if det == 0.0 {
            continue;
        }
        let y2 = (y[j] as f64 + lc_gain * det as f64).clamp(0.0, 255.0) as f32;
        if y[j] > 0.5 {
            let mut s = y2 / y[j];
            if s > 1.0 {
                // 同 apply_pivot_scale: 不把任何通道推过 255
                let m = dch[0][j].max(dch[1][j]).max(dch[2][j]);
                if m > 255.0 {
                    s = 1.0;
                } else if m > 0.0 {
                    s = s.min(255.0 / m);
                }
            }
            for c in 0..3 {
                dch[c][j] = (dch[c][j] * s).clamp(0.0, 255.0);
            }
        } else {
            // 近黑区: 等量平移三通道, 避免比值放大噪声
            let d = y2 - y[j];
            if d != 0.0 {
                for c in 0..3 {
                    dch[c][j] = (dch[c][j] + d).clamp(0.0, 255.0);
                }
            }
        }
    }
}

/// 紫色修复① (调性域): 剪影像素按地面处理 — 向近黑中性压暗。
///
/// 实测归因修正: 柱体在累积段本就只有参考帧贡献 (星点门控已冻结),
/// 紫来自参考帧近黑通道比 (线性 R/G=3.25) 被调性枢轴+全局局部对比
/// 抬升 (地面同量级线性值因周围暗被压到近黑, 柱体周围是亮辉光被
/// 抬起)。故剪影须在调性域按地面语义压暗中性化, 作用域由连通
/// 剪影因子平面限定, 天空/星云像素因子为 0 不受影响。
pub fn silhouette_ground_s(st: &mut BandStore, p_argb: i32, p_factor: i32, w: i32, h: i32) -> PRes<()> {
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut argb = band_i(st, p_argb, w, y0, rows)?;
        let factor = band_f(st, p_factor, w, y0, rows)?;
        let mut dirty = false;
        for j in 0..argb.len() {
            let f = factor[j];
            if f <= 0.001 {
                continue;
            }
            let p = argb[j];
            let (r, g, b) = (argb_r(p) as f32, argb_g(p) as f32, argb_b(p) as f32);
            let lum = 0.299 * r + 0.587 * g + 0.114 * b;
            let target = lum * 0.22;
            let a = (f * 0.92).clamp(0.0, 1.0);
            let nr = clamp255((r * (1.0 - a) + target * a).round() as i32);
            let ng = clamp255((g * (1.0 - a) + target * a).round() as i32);
            let nb = clamp255((b * (1.0 - a) + target * a).round() as i32);
            argb[j] = pack_argb(nr, ng, nb);
            dirty = true;
        }
        if dirty {
            st.write_band_i(p_argb, y0, &argb, rows)?;
        }
    }
    Ok(())
}

/// 色度降噪 (S 版): 只平滑 Cb/Cr (box r=2), 亮度逐位不变, G 由 Y 与平滑后的 R/B 反推。
/// v68.27: SF_CHROMA_SMOOTH_AMT 混合强度 (1=全量替换=v68.26, 0=不平滑)。
pub fn chroma_smooth_s(st: &mut BandStore, p_argb: i32, w: i32, h: i32) -> PRes<()> {
    let amt = std::env::var("SF_CHROMA_SMOOTH_AMT")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    const BAND: i32 = 256;
    let m_margin: i32 = gsi(2);
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let sy0 = (y0 - m_margin).max(0);
        let sy1 = (y1 + m_margin).min(h);
        let sh = sy1 - sy0;
        let sn = (sh * w) as usize;
        let band = band_i(st, p_argb, w, sy0, sh)?;
        let mut yy = vec![0f32; sn];
        let mut cb = vec![0f32; sn];
        let mut cr = vec![0f32; sn];
        for j in 0..sn {
            let p = band[j];
            let (r, g, b) = (argb_r(p) as f32, argb_g(p) as f32, argb_b(p) as f32);
            let yv = 0.299 * r + 0.587 * g + 0.114 * b;
            yy[j] = yv;
            cb[j] = b - yv;
            cr[j] = r - yv;
        }
        let cb_s = box_blur(&cb, w, sh, gsi(2));
        let cr_s = box_blur(&cr, w, sh, gsi(2));
        let rows = y1 - y0;
        let mut out = vec![0i32; (rows * w) as usize];
        for y in y0..y1 {
            let sbase = ((y - sy0) * w) as usize;
            let base = ((y - y0) * w) as usize;
            for x in 0..w as usize {
                let sj = sbase + x;
                let yv = yy[sj];
                // amt=1 须与旧全量替换逐位一致 (a+(b-a)*1 浮点不恒等)。
                let (cr_v, cb_v) = if amt >= 1.0 {
                    (cr_s[sj], cb_s[sj])
                } else if amt <= 0.0 {
                    (cr[sj], cb[sj])
                } else {
                    (
                        cr[sj] + (cr_s[sj] - cr[sj]) * amt,
                        cb[sj] + (cb_s[sj] - cb[sj]) * amt,
                    )
                };
                let nr = clamp255((yv + cr_v).round() as i32);
                let nb = clamp255((yv + cb_v).round() as i32);
                let ng = clamp255(((yv as f64 - 0.299 * nr as f64 - 0.114 * nb as f64) / 0.587).round() as i32);
                out[base + x] = pack_argb(nr, ng, nb);
            }
        }
        st.write_band_i(p_argb, y0, &out, rows)?;
    }
    Ok(())
}

/// 修复 #2: 堆栈后第二遍孤立单通道尖峰清理。
/// 判据 (逐像素逐通道): v - med3 > max(K * σ_local, FLOOR), 其中 med3 为
/// 该通道 3×3 中位, σ_local = 1.4826 * MAD3; 且其它两通道的超出
/// (v - med3) 都 < max(K * σ_local_other, FLOOR) + OTHER_TOL (未同步抬升)。
/// protect 平面非 0 的像素跳过 (星点/流星本体); 星点核心因邻居同步抬升、
/// med3 本身高而天然不触发。命中像素替换为 med3。返回替换像素数 (逐通道计)。
#[cfg(test)]
#[allow(clippy::needless_range_loop)]
fn clean_spikes_s_reference(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_protect: i32, // -1 = 无保护平面
    w: i32,
    h: i32,
) -> PRes<i32> {
    // v3 修订设计 (夹具 lin_202.npy 实测驱动): 热像素经去马赛克扩散为
    // 同通道小十字, 3x3 窗 MAD 被污染导致阈值虚高漏检; 改 5x5 中位/
    // MAD (十字约 5-9 个污染值, 25 值中位/MAD 仍稳健), 两遍扫掠 (第
    // 一遍压平最亮中心后, 第二遍收拾暴露出的簇成员与边缘新尖峰)。
    const K: f32 = 5.0;
    const FLOOR: f32 = 0.010;
    const OTHER_TOL: f32 = 0.02;
    const BAND: i32 = 256;
    const HALO: i32 = 2;
    let mut replaced_total = 0i32;
    for _pass in 0..2 {
        for y0 in (0..h).step_by(BAND as usize) {
            let y1 = (y0 + BAND).min(h);
            let sy0 = (y0 - HALO).max(0);
            let sy1 = (y1 + HALO).min(h);
            let sh = sy1 - sy0;
            let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                bands[c] = band_f(st, p_img[c], w, sy0, sh)?;
            }
            let prot = if p_protect >= 0 {
                band_b(st, p_protect, w, sy0, sh)?
            } else {
                Vec::new()
            };
            let rows = y1 - y0;
            let mut out: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                out[c] = band_f(st, p_img[c], w, y0, rows)?;
            }
            let mut dirty = false;
            let mut nb = [0f32; 25];
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let sj = sbase + x;
                    if p_protect >= 0 && prot[sj] != 0 {
                        continue;
                    }
                    let mut med = [0f32; 3];
                    let mut exc = [0f32; 3];
                    let mut thr = [0f32; 3];
                    for c in 0..3 {
                        let mut n = 0usize;
                        for dy in -2..=2 {
                            let yy = (y + dy).clamp(0, h - 1);
                            let b2 = ((yy - sy0) * w) as usize;
                            for dx in -2..=2 {
                                let xx = (x as i32 + dx).clamp(0, w - 1);
                                nb[n] = bands[c][b2 + xx as usize];
                                n += 1;
                            }
                        }
                        let mut sorted = nb;
                        sorted.sort_by(|a, b| a.total_cmp(b));
                        let m = sorted[12];
                        med[c] = m;
                        let mut dev = [0f32; 25];
                        for i in 0..25 {
                            dev[i] = (nb[i] - m).abs();
                        }
                        dev.sort_by(|a, b| a.total_cmp(b));
                        let sig = 1.4826 * dev[12];
                        exc[c] = bands[c][sj] - m;
                        thr[c] = (K * sig).max(FLOOR);
                    }
                    for c in 0..3 {
                        if exc[c] > thr[c] {
                            let o1 = (c + 1) % 3;
                            let o2 = (c + 2) % 3;
                            if exc[o1] < thr[o1] + OTHER_TOL && exc[o2] < thr[o2] + OTHER_TOL {
                                out[c][base + x] = med[c];
                                replaced_total += 1;
                                dirty = true;
                            }
                        }
                    }
                }
            }
            if dirty {
                for c in 0..3 {
                    st.write_band_f(p_img[c], y0, &out[c], rows)?;
                }
            }
        }
    }
    Ok(replaced_total)
}

/// 孤立尖峰清理 (见上; 先做快速否决, 结果与 `clean_spikes_s_reference` 逐位一致)。
pub fn clean_spikes_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_protect: i32, // -1 = 无保护平面
    w: i32,
    h: i32,
) -> PRes<i32> {
    // v3 修订设计 (夹具 lin_202.npy 实测驱动): 热像素经去马赛克扩散为
    // 同通道小十字, 3x3 窗 MAD 被污染导致阈值虚高漏检; 改 5x5 中位/
    // MAD (十字约 5-9 个污染值, 25 值中位/MAD 仍稳健), 两遍扫掠 (第
    // 一遍压平最亮中心后, 第二遍收拾暴露出的簇成员与边缘新尖峰)。
    const K: f32 = 5.0;
    const FLOOR: f32 = 0.010;
    const OTHER_TOL: f32 = 0.02;
    const BAND: i32 = 256;
    const HALO: i32 = 2;
    let mut replaced_total = 0i32;
    for _pass in 0..2 {
        for y0 in (0..h).step_by(BAND as usize) {
            let y1 = (y0 + BAND).min(h);
            let sy0 = (y0 - HALO).max(0);
            let sy1 = (y1 + HALO).min(h);
            let sh = sy1 - sy0;
            let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                bands[c] = band_f(st, p_img[c], w, sy0, sh)?;
            }
            let prot = if p_protect >= 0 {
                band_b(st, p_protect, w, sy0, sh)?
            } else {
                Vec::new()
            };
            let rows = y1 - y0;
            let mut out: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                out[c] = band_f(st, p_img[c], w, y0, rows)?;
            }
            let mut dirty = false;
            let mut nb = [0f32; 25];
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let sj = sbase + x;
                    if p_protect >= 0 && prot[sj] != 0 {
                        continue;
                    }
                    // 快速否决 (与原逻辑逐位等价): 要触发必须 exc>thr>=FLOOR, 即 25 个邻值的
                    // 中位 < v-FLOOR, 故至少 13 个邻值 < v-FLOOR (这里放宽到 v-FLOOR/2 防舍入)。
                    // 实机 12.6M 像素里只有极少数像素有候选通道, 其余像素省掉 6 次 25 元素排序。
                    {
                        let xs = [
                            (x as i32 - 2).clamp(0, w - 1) as usize,
                            (x as i32 - 1).clamp(0, w - 1) as usize,
                            x,
                            (x as i32 + 1).clamp(0, w - 1) as usize,
                            (x as i32 + 2).clamp(0, w - 1) as usize,
                        ];
                        let mut rbs = [0usize; 5];
                        for (k, dy) in (-2..=2).enumerate() {
                            rbs[k] = (((y + dy).clamp(0, h - 1) - sy0) * w) as usize;
                        }
                        let mut cand = false;
                        for c in 0..3 {
                            let t = bands[c][sj] - 0.5 * FLOOR;
                            let mut cnt = 0u32;
                            for &rb in rbs.iter() {
                                for &xx in xs.iter() {
                                    cnt += (bands[c][rb + xx] < t) as u32;
                                }
                            }
                            if cnt >= 13 {
                                cand = true;
                                break;
                            }
                        }
                        if !cand {
                            continue;
                        }
                    }
                    let mut med = [0f32; 3];
                    let mut exc = [0f32; 3];
                    let mut thr = [0f32; 3];
                    for c in 0..3 {
                        let mut n = 0usize;
                        for dy in -2..=2 {
                            let yy = (y + dy).clamp(0, h - 1);
                            let b2 = ((yy - sy0) * w) as usize;
                            for dx in -2..=2 {
                                let xx = (x as i32 + dx).clamp(0, w - 1);
                                nb[n] = bands[c][b2 + xx as usize];
                                n += 1;
                            }
                        }
                        let mut sorted = nb;
                        sorted.sort_by(|a, b| a.total_cmp(b));
                        let m = sorted[12];
                        med[c] = m;
                        let mut dev = [0f32; 25];
                        for i in 0..25 {
                            dev[i] = (nb[i] - m).abs();
                        }
                        dev.sort_by(|a, b| a.total_cmp(b));
                        let sig = 1.4826 * dev[12];
                        exc[c] = bands[c][sj] - m;
                        thr[c] = (K * sig).max(FLOOR);
                    }
                    for c in 0..3 {
                        if exc[c] > thr[c] {
                            let o1 = (c + 1) % 3;
                            let o2 = (c + 2) % 3;
                            if exc[o1] < thr[o1] + OTHER_TOL && exc[o2] < thr[o2] + OTHER_TOL {
                                out[c][base + x] = med[c];
                                replaced_total += 1;
                                dirty = true;
                            }
                        }
                    }
                }
            }
            if dirty {
                for c in 0..3 {
                    st.write_band_f(p_img[c], y0, &out[c], rows)?;
                }
            }
        }
    }
    Ok(replaced_total)
}

/// 逐像素比值中位数: 对 stats 三元组取 e_c/e_o (仅 e_o > 0.05 的样本)。
fn median_ratio(px: &[[f32; 3]], c: usize, o: usize) -> f64 {
    let mut vals: Vec<f64> = Vec::with_capacity(px.len());
    for e in px {
        if e[o] > 0.05 && e[c] > 0.0 {
            vals.push(e[c] as f64 / e[o] as f64);
        }
    }
    if vals.len() < 5 {
        return f64::NAN;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    vals[vals.len() / 2]
}

/// 修复 #1: 流星高光削顶重建 (线性融合阶段, blend_meteor_cov_s 之前)。
///
/// 机制: 一级融合命中像素构成连通分量 (流星/卫星等瞬变结构); 分量内
/// 某通道若有 >=8 个像素挤在该通道分量最大值 1.5% 以内, 判定该通道
/// 在分量内被削顶 (平台)。用分量内未削顶亮像素的逐通道超出量之和
/// 测通道比, 对平台像素的被削通道按其它未削通道外推重建, 只增不减,
/// 上限为平台超出量的 4 倍。返回重建像素数。
#[allow(clippy::too_many_arguments)]
pub fn reconstruct_clip_s(
    st: &mut BandStore,
    p_mean: [i32; 3],
    p_max: [i32; 3],
    p_cov: i32,
    p_bg: [i32; 3],
    w: i32,
    h: i32,
    noise_sig: f32,
) -> PRes<i32> {
    const BAND: i32 = 256;
    // ---- 步骤 1: 一级命中掩膜 ----
    let p_hit = st.alloc_zeroed(U8)?;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        let mut mean: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            mean[c] = band_f(st, p_mean[c], w, y0, rows)?;
            mx[c] = band_f(st, p_max[c], w, y0, rows)?;
            bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
        }
        let cov = band_b(st, p_cov, w, y0, rows)?;
        let mut hit = vec![0u8; n];
        for j in 0..n {
            let cov_frac = cov[j] as f32 / 255.0;
            let cov_s = METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac;
            for c in 0..3 {
                let off = (METEOR_K1 * bg[c][j].max(0.0)).max(METEOR_NS1 * noise_sig) * cov_s;
                if mx[c][j] > mean[c][j] * METEOR_RATIO_F + off && mx[c][j] > mean[c][j] {
                    hit[j] = 1;
                    break;
                }
            }
        }
        st.write_band_b(p_hit, y0, &hit, rows)?;
    }
    // ---- 步骤 2: 流式并查集标记 ----
    let p_lab = st.alloc(U32)?;
    let mut parent: Vec<i32> = vec![0; 1024];
    let mut n_lab = 0i32;
    let mut prev_lab = vec![0i32; w as usize];
    let mut cur_lab = vec![0i32; w as usize];
    let mut prev_hit = vec![0u8; w as usize];
    let mut cur_hit = vec![0u8; w as usize];
    for y in 0..h {
        st.read_band_b(p_hit, y, &mut cur_hit, 1)?;
        for x in 0..w as usize {
            if cur_hit[x] == 0 {
                cur_lab[x] = 0;
                continue;
            }
            let mut nb = [0i32; 4];
            let mut nn = 0usize;
            if x > 0 && cur_hit[x - 1] != 0 {
                nb[nn] = cur_lab[x - 1];
                nn += 1;
            }
            if y > 0 {
                if x > 0 && prev_hit[x - 1] != 0 {
                    nb[nn] = prev_lab[x - 1];
                    nn += 1;
                }
                if prev_hit[x] != 0 {
                    nb[nn] = prev_lab[x];
                    nn += 1;
                }
                if x + 1 < w as usize && prev_hit[x + 1] != 0 {
                    nb[nn] = prev_lab[x + 1];
                    nn += 1;
                }
            }
            if nn == 0 {
                n_lab += 1;
                if n_lab as usize >= parent.len() {
                    parent.resize(parent.len() * 2, 0);
                }
                parent[n_lab as usize] = n_lab;
                cur_lab[x] = n_lab;
            } else {
                let rep = nb[0];
                let r0 = find_root(&mut parent, nb[0]);
                for i in 1..nn {
                    let r = find_root(&mut parent, nb[i]);
                    if r != r0 {
                        parent[r as usize] = r0;
                    }
                }
                cur_lab[x] = rep;
            }
        }
        st.write_band_i(p_lab, y, &cur_lab, 1)?;
        std::mem::swap(&mut prev_lab, &mut cur_lab);
        std::mem::swap(&mut prev_hit, &mut cur_hit);
    }
    st.free_plane(p_hit);
    let nl = (n_lab + 1) as usize;
    // ---- 步骤 3a: 每根计数/包围盒/通道最大值/最大超出亮度 ----
    let mut cnt = vec![0i32; nl];
    let mut minx = vec![w; nl];
    let mut maxx = vec![0i32; nl];
    let mut miny = vec![h; nl];
    let mut maxy = vec![0i32; nl];
    let mut maxv = vec![[0f32; 3]; nl];
    let mut max_e_l = vec![0f32; nl];
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    cnt[r] += 1;
                    if (x as i32) < minx[r] {
                        minx[r] = x as i32;
                    }
                    if (x as i32) > maxx[r] {
                        maxx[r] = x as i32;
                    }
                    if y < miny[r] {
                        miny[r] = y;
                    }
                    if y > maxy[r] {
                        maxy[r] = y;
                    }
                    let j = base + x;
                    let mut e_l = 0f32;
                    for c in 0..3 {
                        if mx[c][j] > maxv[r][c] {
                            maxv[r][c] = mx[c][j];
                        }
                        e_l += [0.299, 0.587, 0.114][c] * (mx[c][j] - bg[c][j]).max(0.0);
                    }
                    if e_l > max_e_l[r] {
                        max_e_l[r] = e_l;
                    }
                }
            }
        }
    }
    if std::env::var("SF_DEBUG").is_ok() {
        let mut idx: Vec<usize> = (1..nl).filter(|&r| cnt[r] > 0).collect();
        idx.sort_by_key(|&r| -cnt[r]);
        eprintln!("[recon] components={} noise_sig={:.4}", idx.len(), noise_sig);
        for &r in idx.iter().take(6) {
            let diag = (((maxx[r] - minx[r]) as f64).powi(2) + ((maxy[r] - miny[r]) as f64).powi(2)).sqrt();
            eprintln!("[recon] comp root={} cnt={} diag={:.0} max_e_l={:.3} maxv=({:.3},{:.3},{:.3}) bbox=({}..{},{}..{})",
                r, cnt[r], diag, max_e_l[r], maxv[r][0], maxv[r][1], maxv[r][2], minx[r], maxx[r], miny[r], maxy[r]);
        }
    }
    // 分量筛选: 像素数/对角线达标且亮度显著 (与弱通道同量级门)
    let mut comp_ok = vec![false; nl];
    for r in 1..nl {
        if cnt[r] == 0 {
            continue;
        }
        let diag = (((maxx[r] - minx[r]) as f64).powi(2) + ((maxy[r] - miny[r]) as f64).powi(2)).sqrt();
        // 注: 计数上限不用弱通道的 6x (那是低门槛候选的线宽); 一级命中
        // 的流星横剖面含高斯翼约 8px 宽, 实测 cnt/diag ~ 8, 取 12x。
        comp_ok[r] = cnt[r] >= 25
            && diag >= 25.0
            && max_e_l[r] > 8.0 * noise_sig
            && (cnt[r] as f32) <= 12.0 * diag as f32 + 40.0;
    }
    // ---- 步骤 3b: 平台计数 ----
    let mut near = vec![[0i32; 3]; nl];
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
            }
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    if !comp_ok[r] {
                        continue;
                    }
                    let j = base + x;
                    for c in 0..3 {
                        if maxv[r][c] > 0.0 && mx[c][j] >= 0.985 * maxv[r][c] {
                            near[r][c] += 1;
                        }
                    }
                }
            }
        }
    }
    let mut plateau = vec![[false; 3]; nl];
    let mut any_plateau = vec![false; nl];
    for r in 1..nl {
        if !comp_ok[r] {
            continue;
        }
        for c in 0..3 {
            plateau[r][c] = near[r][c] >= 8;
            any_plateau[r] = any_plateau[r] || plateau[r][c];
        }
    }
    // ---- 步骤 3c: 未削顶亮像素的通道超出三元组 ----
    // 比值估计用逐像素比值的中位数: warp 涂抹使"半削顶"像素 (未达平台
    // 带但 G 已被削低) 与分量内亮星都会污染求和比 (夹具实测求和比
    // g/r=0.18, 真值约 1.1), 中位数对这两类污染稳健。
    let mut stats_px: Vec<Vec<[f32; 3]>> = (0..nl).map(|_| Vec::new()).collect();
    let mut n_stats = vec![0i32; nl];
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    if !comp_ok[r] || !any_plateau[r] {
                        continue;
                    }
                    let j = base + x;
                    let mut e = [0f32; 3];
                    let mut e_l = 0f32;
                    for c in 0..3 {
                        e[c] = mx[c][j] - bg[c][j];
                        e_l += [0.299, 0.587, 0.114][c] * e[c].max(0.0);
                    }
                    // 0.18: max_e_l 可能被分量内亮星抬高, 门太高会把流星
                    // 尾段 (未削顶统计的主力) 排除在外 (夹具实测驱动)。
                    if e_l < 0.18 * max_e_l[r] {
                        continue;
                    }
                    // 未削顶: 任一平台通道都未达平台带
                    let mut clean = true;
                    for c in 0..3 {
                        if plateau[r][c] && mx[c][j] >= 0.985 * maxv[r][c] {
                            clean = false;
                            break;
                        }
                    }
                    if !clean {
                        continue;
                    }
                    if e[0] <= 0.0 || e[1] <= 0.0 || e[2] <= 0.0 {
                        continue;
                    }
                    if stats_px[r].len() < 20000 {
                        stats_px[r].push(e);
                    }
                    n_stats[r] += 1;
                }
            }
        }
    }
    if std::env::var("SF_DEBUG").is_ok() {
        for r in 1..nl {
            if any_plateau[r] {
                eprintln!("[recon] plateau comp root={} near=({},{},{}) plateau=({},{},{}) n_stats={} ratios g/r={:.3} b/r={:.3}",
                    r, near[r][0], near[r][1], near[r][2],
                    plateau[r][0], plateau[r][1], plateau[r][2],
                    n_stats[r],
                    median_ratio(&stats_px[r], 1, 0),
                    median_ratio(&stats_px[r], 2, 0));
            }
        }
    }
    // ---- 步骤 3d: 写回重建 ----
    let mut reconstructed = 0i32;
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            let mut dirty = [false; 3];
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    if !comp_ok[r] || !any_plateau[r] || n_stats[r] < 10 {
                        continue;
                    }
                    let j = base + x;
                    let mut e = [0f32; 3];
                    for c in 0..3 {
                        e[c] = mx[c][j] - bg[c][j];
                    }
                    let mut touched = false;
                    for c in 0..3 {
                        // 写回带放宽到 0.90*maxv: warp 双线性涂抹使削顶区
                        // 边缘像素低于平台值, 它们同样需要重建 (只增不减
                        // 且 est 须超过现值 2%, 不会误伤未削顶像素)。
                        if !plateau[r][c] || mx[c][j] < 0.90 * maxv[r][c] {
                            continue;
                        }
                        // 由其它未削顶通道外推
                        let mut ests: [f64; 2] = [0.0; 2];
                        let mut ne = 0usize;
                        for o in 0..3 {
                            if o == c {
                                continue;
                            }
                            if plateau[r][o] && mx[o][j] >= 0.985 * maxv[r][o] {
                                continue; // 该通道在此像素也削顶
                            }
                            if e[o] <= 0.0 {
                                continue;
                            }
                            let ratio = median_ratio(&stats_px[r], c, o); // E_c 每单位 E_o (中位)
                            if !(0.15..=6.0).contains(&ratio) {
                                continue;
                            }
                            ests[ne] = e[o] as f64 * ratio;
                            ne += 1;
                        }
                        if ne == 0 {
                            continue;
                        }
                        let mut est = if ne == 2 {
                            (ests[0] + ests[1]) / 2.0
                        } else {
                            ests[0]
                        };
                        let cap = 4.0 * (maxv[r][c] - bg[c][j]).max(0.0) as f64;
                        if est > cap {
                            est = cap;
                        }
                        if est > e[c] as f64 * 1.02 {
                            mx[c][j] = bg[c][j] + est as f32;
                            dirty[c] = true;
                            touched = true;
                        }
                    }
                    if touched {
                        reconstructed += 1;
                    }
                }
            }
            for c in 0..3 {
                if dirty[c] {
                    st.write_band_f(p_max[c], y0, &mx[c], rows)?;
                }
            }
        }
    }
    st.free_plane(p_lab);
    Ok(reconstructed)
}

/// 修复 #6 (v3.1.2 立, v3.1.3 扩展): 星核削顶重建 (堆栈域, 线性组装
/// 阶段, 流星融合之后)。
///
/// §21 定案: 星核偏红源于单帧传感器削顶——亮核 Bayer 单元 G/B 多数
/// 已顶格 (实测 42%/52%), 通量被钉死, R 尚有余量继续增长, 栈内呈
/// R/G、B/G 随亮度单调膨胀。旧修复 #1 只作用于流星命中分量的 max
/// 平面, 星核 (max≈mean, 非瞬变) 结构性进不了其掩膜, 故真机仅修正
/// 个位数像素。本函数直接在堆栈均值图上重建: 检测紧致亮核, 用核
/// 自身未削顶翼部 (r 7..12) 的通道能量分数 f_c, 在核心 (r<=6) 对
/// 明显低于 f_c * S (S=三通道超出之和) 的通道只增补齐, 多轮迭代
/// (补齐后 S 增大再补), 末轮对已判定削顶的核精确化到 f_c*S。
/// 参数由真实 25 帧集原型标定 (§22): 暗档色比漂移 0.00%, 亮-中
/// R/G 差关闭 81%、B/G 差关闭 77%; 合成削顶星夹具 9/9 回到真值
/// ±15% 内 (末轮精确化后)。
///
/// v3.1.3 扩展 (§24): v3.1.2 的色比抬升只改数值不改形状, 且对
/// 「已高于 f_c*S 的削顶通道」 (典型如 B: 本征向心集中, 平台值常
/// 高于 f_B*S) 永不触发——深饱和组 B/G 关闭仅约 1 成。先验证后动
/// 手: 逐星翼部锚定 PSF 外推在真实数据上不可靠 (星光在 r>=2.25
/// 已低于局部背景残差, 峰值预测误差 0.1x..3x), 故退到经验剖面级
/// 联缩放: 逐通道椭圆径向剖面 (矩心+椭圆率), 以低阈值统计核
/// (暗星为主, 未削顶) 的逐通道内比值 prof[b]/prof[b+1] (b=0..5)
/// 群体 p75 为形状参照; 逐核由 bin6 (r 3.0..3.5) 向内走链: 观测
/// >=97% 链预测视为干净并重新锚定, 否则该 bin 被压平、目标取链
/// 预测 (可跨越任意宽的平台), bin 中位平移写回 (保留像素间相对
/// 结构), 只增不减, bin0 另有 2.0x 安全帽与逐 bin 3x 帽; 之后
/// 接 v3.1.2 抬升 (原样)。级联仅作用于与参考帧星表匹配的核:
/// 流星头等瞬变源不在星表内, 只跳过级联步、抬升照旧 (流星头颜
/// 色由抬升修复, §23 达标, 不动); 主档流星掩膜不可用作门控——
/// 其在 ±4px 盒内的覆盖计数星核中位 29/81、流星头 31/81, 不可
/// 区分 (§24 校准实测)。紧致性门挡
/// 下的高亮弥散团块另走弥散补色: 须有平台证据 (某通道中心盘均
/// 值 >=2.5 且 >=0.93*相邻环均值) 才以大环带分数做只增色比抬升
/// (r<=10, 无精确轮); 无证据 (如星系核: 平滑尖峰、无平台、中心
/// 色比反低于翼部) 不动, 不伪造颜色。
///
/// 安全性: 只增不减; 峰值门 (亮度超出 > max(1.2, 40*bg, 100*sig))
/// 把未削顶的暗/中星挡在候选外; 紧致性门 (r 8..10 环均值 > 15% 峰
/// 值即跳过点核路径) 排除星系核等弥散目标与流星轨; p_excl (弱信
/// 号掩膜) 中心 4px 内有标记的核跳过——主档流星掩膜不可用作整体
/// 排除: 它在亮星核处因 max/mean 对比大面积命中, 会误杀全部目标
/// 星核 (§22 实测); 它只用于级联步的逐核门控。不新增 BandStore
/// 平面, 瞬时内存为带缓冲与逐核剖面 (~10MB 量级)。
pub struct StarReconStats {
    pub lift_px: i32,
    pub lift_cores: i32,
    pub cascade_px: i32,
    pub cascade_cores: i32,
    pub diffuse_px: i32,
    pub diffuse_blobs: i32,
}

const PROF_NB: usize = 28;

/// 椭圆径向剖面 (0.5px bin, 逐 bin 中位)。vals 与 re 等长。
fn prof_median(vals: &[f64], re: &[f32]) -> [f64; PROF_NB] {
    let mut bins: [Vec<f64>; PROF_NB] = Default::default();
    for (i, &v) in vals.iter().enumerate() {
        let b = ((re[i] / 0.5) as usize).min(PROF_NB - 1);
        bins[b].push(v);
    }
    let mut out = [f64::NAN; PROF_NB];
    for (b, bin) in bins.iter_mut().enumerate() {
        if bin.is_empty() {
            continue;
        }
        bin.sort_by(|a, c| a.total_cmp(c));
        let n = bin.len();
        out[b] = if n % 2 == 1 {
            bin[n / 2]
        } else {
            0.5 * (bin[n / 2 - 1] + bin[n / 2])
        };
    }
    out
}

/// 核几何: 矩心 (S>25% 峰, r<=6) 与椭圆率 (S>8% 峰, r<=9 二阶矩,
/// q 钳 [1, 2.5])。返回 (ox, oy, q, theta), 坐标为窗口内偏移 (px)。
fn core_geometry(
    s_of: &[f64],
    r_of: &[f32],
    wsz: usize,
    win: i32,
    peak_s: f64,
) -> (f64, f64, f64, f64) {
    let (mut sw, mut sx, mut sy) = (0f64, 0f64, 0f64);
    for iy in 0..wsz {
        for ix in 0..wsz {
            let i = iy * wsz + ix;
            if r_of[i] <= 6.0 && s_of[i] > 0.25 * peak_s {
                let wgt = s_of[i];
                sw += wgt;
                sx += wgt * (ix as i32 - win) as f64;
                sy += wgt * (iy as i32 - win) as f64;
            }
        }
    }
    let (ox, oy) = if sw > 0.0 {
        (sx / sw, sy / sw)
    } else {
        (0.0, 0.0)
    };
    let thr = 0.08 * peak_s;
    let (mut tw, mut mx, mut my) = (0f64, 0f64, 0f64);
    for iy in 0..wsz {
        for ix in 0..wsz {
            let i = iy * wsz + ix;
            if r_of[i] <= 9.0 && s_of[i] > thr {
                let wgt = s_of[i] - thr;
                tw += wgt;
                mx += wgt * (ix as i32 - win) as f64;
                my += wgt * (iy as i32 - win) as f64;
            }
        }
    }
    if tw <= 0.0 {
        return (ox, oy, 1.0, 0.0);
    }
    let (cxm, cym) = (mx / tw, my / tw);
    let (mut cxx, mut cyy, mut cxy) = (0f64, 0f64, 0f64);
    for iy in 0..wsz {
        for ix in 0..wsz {
            let i = iy * wsz + ix;
            if r_of[i] <= 9.0 && s_of[i] > thr {
                let wgt = s_of[i] - thr;
                let dx = (ix as i32 - win) as f64 - cxm;
                let dy = (iy as i32 - win) as f64 - cym;
                cxx += wgt * dx * dx;
                cyy += wgt * dy * dy;
                cxy += wgt * dx * dy;
            }
        }
    }
    cxx /= tw;
    cyy /= tw;
    cxy /= tw;
    let tr = cxx + cyy;
    let det = cxx * cyy - cxy * cxy;
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let l1 = tr / 2.0 + disc;
    let l2 = (tr / 2.0 - disc).max(1e-9);
    let q = (l1 / l2).sqrt().clamp(1.0, 2.5);
    let theta = 0.5 * (2.0 * cxy).atan2(cxx - cyy);
    (ox, oy, q, theta)
}

/// 椭圆半径图 (长轴沿 theta, 轴比 q)。
fn ellip_radius(ox: f64, oy: f64, q: f64, theta: f64, wsz: usize, win: i32) -> Vec<f32> {
    let (ct, st) = (theta.cos(), theta.sin());
    let mut re = vec![0f32; wsz * wsz];
    for iy in 0..wsz {
        for ix in 0..wsz {
            let dx = (ix as i32 - win) as f64 - ox;
            let dy = (iy as i32 - win) as f64 - oy;
            let u = dx * ct + dy * st;
            let v = -dx * st + dy * ct;
            re[iy * wsz + ix] = ((u / q) * (u / q) + v * v).sqrt() as f32;
        }
    }
    re
}

/// p75 (最近秩)。样本 <8 返回 None。取上四分位: 样本含大量已削
/// 顶核 (内比值被压向 1), 群体真实形状在分布上部。
fn pct75(mut v: Vec<f64>) -> Option<f64> {
    v.retain(|x| x.is_finite() && *x > 0.0);
    if v.len() < 8 {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((0.75 * v.len() as f64).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1);
    Some(v[idx])
}

#[allow(clippy::too_many_arguments)]
pub fn reconstruct_star_cores_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_excl_a: i32,
    p_excl_b: i32,
    ref_stars: &[Star],
    w: i32,
    h: i32,
    noise_sig: f32,
    bg_lum: f32,
) -> PRes<StarReconStats> {
    const BAND: i32 = 128;
    const HALO: i32 = 24;
    const WIN: i32 = 22; // 窗口半宽
    const R_APPLY: f32 = 6.0;
    const WING: (f32, f32) = (7.0, 12.0);
    const BGANN: (f32, f32) = (15.0, 20.0);
    const RING: (f32, f32) = (8.0, 10.0);
    const TOL: f64 = 0.80;
    const COMPACT_MAX: f64 = 0.15;
    // v3.1.3 级联: 逐 bin 触发余量 (观测 >=97% 链预测即视为干净,
    // 重新锚定) 与 bin0 安全帽
    const CAS_TRIG: f64 = 0.97;
    const CAS_CAP01: f64 = 2.0;
    const CAS_BINS: usize = 6; // 级联覆盖 bin 0..=5, 锚 bin 6 (r 3.0..3.5)
    // v3.1.3 弥散补色: 峰值门/平台证据/作用半径
    const DIFF_PEAK_MIN: f64 = 6.0;
    const DIFF_PLAT: f64 = 0.93;
    const DIFF_CHAN_MIN: f64 = 2.5;
    const DIFF_WING: (f32, f32) = (12.0, 18.0);
    const DIFF_R: f32 = 10.0;
    let peak_thr = 1.2f32.max(40.0 * bg_lum).max(100.0 * noise_sig);
    // 统计相位专用低阈值: 暗星未削顶, 是内比值样本的主力 (亮核多
    // 已削顶, 直接统计会把形状参照压扁)。
    let stats_thr = 0.30f32.max(30.0 * noise_sig);
    let mut stats = StarReconStats {
        lift_px: 0,
        lift_cores: 0,
        cascade_px: 0,
        cascade_cores: 0,
        diffuse_px: 0,
        diffuse_blobs: 0,
    };

    // ---- 相位 1: 候选检测 (带式, 中央行内 5x5 局部极大) ----
    let mut cand: Vec<(i32, i32, f32)> = Vec::new(); // (y, x, peak_lum_excess)
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let sy0 = (y0 - HALO).max(0);
        let sy1 = (y1 + HALO).min(h);
        let srows = sy1 - sy0;
        let mut lum = vec![0f32; (srows * w) as usize];
        for c in 0..3 {
            let band = band_f(st, p_img[c], w, sy0, srows)?;
            let k = [0.299f32, 0.587, 0.114][c];
            for j in 0..lum.len() {
                lum[j] += k * band[j];
            }
        }
        let wu = w as usize;
        for y in y0..y1 {
            let ly = (y - sy0) as usize;
            if ly < 2 || ly + 2 >= srows as usize {
                continue;
            }
            for x in 2..(w - 2) {
                let xu = x as usize;
                let v = lum[ly * wu + xu];
                if v - bg_lum <= stats_thr {
                    continue;
                }
                let mut is_max = true;
                'nb: for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        if lum[((ly as i32 + dy) as usize) * wu + (xu as i32 + dx) as usize] > v {
                            is_max = false;
                            break 'nb;
                        }
                    }
                }
                if is_max {
                    cand.push((y, x, v - bg_lum));
                }
            }
        }
    }
    // ---- 全局 NMS: 峰值降序, 欧氏间距 <14 抑制 ----
    cand.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut all_cores: Vec<(i32, i32, f32)> = Vec::new();
    for &(y, x, ex) in &cand {
        if all_cores
            .iter()
            .any(|&(cy, cx, _)| (y - cy) * (y - cy) + (x - cx) * (x - cx) < 196)
        {
            continue;
        }
        all_cores.push((y, x, ex));
    }
    if all_cores.len() > 4000 {
        all_cores.truncate(4000);
    }
    // 重建核 = 超过峰值门者 (与 v3.1.2 同口径: NMS 亮者优先, 暗核不
    // 抑制亮核, 集合与旧实现一致); 统计核 = 全部 (含暗星)。
    let mut cores: Vec<(i32, i32)> = all_cores
        .iter()
        .filter(|&&(_, _, ex)| ex > peak_thr)
        .map(|&(y, x, _)| (y, x))
        .collect();
    let mut stats_cores: Vec<(i32, i32)> =
        all_cores.iter().map(|&(y, x, _)| (y, x)).collect();
    if std::env::var("SF_DEBUG").is_ok() {
        eprintln!(
            "[starcores] cand={} cores={} stats_cores={} peak_thr={:.3} bg_lum={:.4} noise_sig={:.4}",
            cand.len(),
            cores.len(),
            stats_cores.len(),
            peak_thr,
            bg_lum,
            noise_sig
        );
    }
    if cores.is_empty() && stats_cores.is_empty() {
        return Ok(stats);
    }
    // 按带分组 (核心中心所在带)
    cores.sort_by_key(|&(y, _)| y);
    stats_cores.sort_by_key(|&(y, _)| y);

    // 窗口几何查表 (45x45)
    let wsz = (2 * WIN + 1) as usize;
    let mut r_of = vec![0f32; wsz * wsz];
    for iy in 0..wsz {
        for ix in 0..wsz {
            let dx = ix as i32 - WIN;
            let dy = iy as i32 - WIN;
            r_of[iy * wsz + ix] = ((dx * dx + dy * dy) as f32).sqrt();
        }
    }

    // 窗口抽取 (含 BGANN 中位背景扣除), 与 v3.1.2 相位 2 同口径。
    let extract = |bands: &[Vec<f32>; 3], sy0: i32, cy: i32, cx: i32| -> (Vec<[f64; 3]>, [f64; 3]) {
        let wu = w as usize;
        let mut e = vec![[0f64; 3]; wsz * wsz];
        let mut ann: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for iy in 0..wsz {
            let gy = cy - WIN + iy as i32 - sy0;
            for ix in 0..wsz {
                let gx = cx - WIN + ix as i32;
                let j = (gy as usize) * wu + gx as usize;
                let r = r_of[iy * wsz + ix];
                for c in 0..3 {
                    let v = bands[c][j] as f64;
                    e[iy * wsz + ix][c] = v;
                    if r >= BGANN.0 && r <= BGANN.1 {
                        ann[c].push(v);
                    }
                }
            }
        }
        let mut bgv = [0f64; 3];
        for c in 0..3 {
            ann[c].sort_by(|a, b| a.total_cmp(b));
            bgv[c] = ann[c][ann[c].len() / 2];
            for px in e.iter_mut() {
                px[c] -= bgv[c];
            }
        }
        (e, bgv)
    };
    // S 图与 3x3 峰值
    let s_and_peak = |e: &[[f64; 3]]| -> (Vec<f64>, f64) {
        let mut s_of = vec![0f64; wsz * wsz];
        for (i, px) in e.iter().enumerate() {
            s_of[i] = px[0] + px[1] + px[2];
        }
        let mut peak_s = 0f64;
        for iy in (WIN - 1) as usize..=(WIN + 1) as usize {
            for ix in (WIN - 1) as usize..=(WIN + 1) as usize {
                peak_s = peak_s.max(s_of[iy * wsz + ix]);
            }
        }
        (s_of, peak_s)
    };
    // 紧致性门与翼部分数门 (点核路径与统计相位共用口径)
    let compact_ok = |s_of: &[f64], peak_s: f64| -> bool {
        let (mut ring_sum, mut ring_n) = (0f64, 0i32);
        for i in 0..s_of.len() {
            let r = r_of[i];
            if r >= RING.0 && r <= RING.1 {
                ring_sum += s_of[i];
                ring_n += 1;
            }
        }
        ring_n > 0 && ring_sum / ring_n as f64 <= COMPACT_MAX * peak_s
    };
    let wing_frac = |e: &[[f64; 3]], s_of: &[f64]| -> Option<[f64; 3]> {
        let (mut wing_s, mut wing_c) = (0f64, [0f64; 3]);
        for i in 0..s_of.len() {
            let r = r_of[i];
            if r >= WING.0 && r <= WING.1 {
                wing_s += s_of[i];
                for c in 0..3 {
                    wing_c[c] += e[i][c];
                }
            }
        }
        if wing_s <= 0.0 {
            return None;
        }
        let f = [wing_c[0] / wing_s, wing_c[1] / wing_s, wing_c[2] / wing_s];
        if f.iter().any(|&v| v <= 0.02 || v >= 0.96) {
            return None;
        }
        Some(f)
    };

    // ---- 相位 1.5 (v3.1.3): 群体内比值统计 ----
    // 逐带读图, 对通过点核门的核收集逐通道椭圆剖面内比值样本。
    let mut samples: [[Vec<f64>; 7]; 3] = Default::default(); // [c][b] prof[b]/prof[6] 样本
    {
        let mut ci = 0usize;
        for y0 in (0..h).step_by(BAND as usize) {
            let y1 = (y0 + BAND).min(h);
            let band_cores: Vec<(i32, i32)> = {
                let mut v = Vec::new();
                while ci < stats_cores.len() && stats_cores[ci].0 < y1 {
                    if stats_cores[ci].0 >= y0 {
                        v.push(stats_cores[ci]);
                    }
                    ci += 1;
                }
                v
            };
            if band_cores.is_empty() {
                continue;
            }
            let sy0 = (y0 - HALO).max(0);
            let sy1 = (y1 + HALO).min(h);
            let srows = sy1 - sy0;
            let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                bands[c] = band_f(st, p_img[c], w, sy0, srows)?;
            }
            for &(cy, cx) in &band_cores {
                if cx - WIN < 0 || cx + WIN >= w || cy - WIN < 0 || cy + WIN >= h {
                    continue;
                }
                let (e, _bgv) = extract(&bands, sy0, cy, cx);
                let (s_of, peak_s) = s_and_peak(&e);
                if peak_s <= 0.0 {
                    continue;
                }
                if !compact_ok(&s_of, peak_s) || wing_frac(&e, &s_of).is_none() {
                    continue;
                }
                let (ox, oy, q, theta) = core_geometry(&s_of, &r_of, wsz, WIN, peak_s);
                let re = ellip_radius(ox, oy, q, theta, wsz, WIN);
                for c in 0..3 {
                    let ch: Vec<f64> = e.iter().map(|p| p[c]).collect();
                    let prof = prof_median(&ch, &re);
                    // 存归一化剖面 prof[b]/prof[6]: 逐核比值在外 bin
                    // 被噪声小分母放大, 先聚合剖面再取比值更稳。
                    if peak_s >= 1.5 && (0..=6).all(|b| prof[b] > 0.0) {
                        for b in 0..=6 {
                            samples[c][b].push(prof[b] / prof[6]);
                        }
                    }
                }
            }
        }
    }
    let mut ratios: [[f64; 6]; 3] = [[0.0; 6]; 3];
    let mut npop: [[f64; 7]; 3] = [[0.0; 7]; 3];
    let mut cascade_on = true;
    for c in 0..3 {
        let mut np = [0f64; 7];
        for b in 0..7 {
            match pct75(std::mem::take(&mut samples[c][b])) {
                Some(v) => np[b] = v,
                None => cascade_on = false,
            }
        }
        npop[c] = np;
        if cascade_on {
            for b in 0..6 {
                ratios[c][b] = (np[b] / np[b + 1]).clamp(1.0, 3.0);
            }
        }
    }
    if std::env::var("SF_DEBUG").is_ok() {
        eprintln!(
            "[starcores] cascade_on={} ratios={:?}",
            cascade_on, ratios
        );
    }

    // 级联门控: 仅与参考帧星表匹配的核 (持续性星点)。流星头等瞬
    // 变源不在参考星表内, 天然排除——主档流星掩膜覆盖率在星核与
    // 流星头处不可区分 (实测中位 29/81 vs 流星头 31/81), 不可用。
    let ref_xy: Vec<(f32, f32)> = ref_stars.iter().map(|s| (s.x, s.y)).collect();
    let cas_allowed = |cx: i32, cy: i32| -> bool {
        ref_xy.iter().any(|&(sx, sy)| {
            (sx - cx as f32).abs() <= 3.0
                && (sy - cy as f32).abs() <= 3.0
                && (sx - cx as f32) * (sx - cx as f32) + (sy - cy as f32) * (sy - cy as f32)
                    <= 9.0
        })
    };

    // ---- 相位 2: 逐带读扩展带, 逐核重建, 写回中央行 ----
    let mut ci = 0usize;
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let band_cores: Vec<(i32, i32)> = {
            let mut v = Vec::new();
            while ci < cores.len() && cores[ci].0 < y1 {
                if cores[ci].0 >= y0 {
                    v.push(cores[ci]);
                }
                ci += 1;
            }
            v
        };
        if band_cores.is_empty() {
            continue;
        }
        let sy0 = (y0 - HALO).max(0);
        let sy1 = (y1 + HALO).min(h);
        let srows = sy1 - sy0;
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, sy0, srows)?;
        }
        let mut excl: Vec<u8> = Vec::new();
        if p_excl_a >= 0 || p_excl_b >= 0 {
            excl = vec![0u8; (srows * w) as usize];
            for p in [p_excl_a, p_excl_b] {
                if p >= 0 {
                    let eb = band_b(st, p, w, sy0, srows)?;
                    for j in 0..excl.len() {
                        if eb[j] != 0 {
                            excl[j] = 1;
                        }
                    }
                }
            }
        }
        let wu = w as usize;
        let mut dirty = false;
        let dbg = std::env::var("SF_DEBUG").is_ok();
        let (mut sk_excl, mut sk_compact, mut sk_wing, sk_frac, mut sk_flat) =
            (0i32, 0i32, 0i32, 0i32, 0i32);
        for &(cy, cx) in &band_cores {
            if cx - WIN < 0 || cx + WIN >= w || cy - WIN < 0 || cy + WIN >= h {
                continue;
            }
            // 流星/弱信号掩膜: 中心切比雪夫 4px 内有标记即跳过
            if !excl.is_empty() {
                let mut bad = false;
                'ex: for dy in -4i32..=4 {
                    for dx in -4i32..=4 {
                        let yy = cy + dy - sy0;
                        let xx = cx + dx;
                        if yy >= 0 && yy < srows && xx >= 0 && xx < w {
                            if excl[(yy * w + xx) as usize] != 0 {
                                bad = true;
                                break 'ex;
                            }
                        }
                    }
                }
                if bad {
                    sk_excl += 1;
                    continue;
                }
            }
            // 级联门控: 无参考星匹配的核 (流星头等瞬变源) 只挡级
            // 联步, 不挡抬升。
            let cas_blocked = !cas_allowed(cx, cy);
            let (mut e, bgv) = extract(&bands, sy0, cy, cx);
            let (s_of, peak_s) = s_and_peak(&e);
            if peak_s <= 0.0 {
                sk_flat += 1;
                continue;
            }
            let f_opt = if compact_ok(&s_of, peak_s) {
                wing_frac(&e, &s_of)
            } else {
                None
            };
            if f_opt.is_none() && !compact_ok(&s_of, peak_s) {
                // 紧致性门未过: 先看弥散补色 (高亮团块+平台证据)
                sk_compact += 1;
                if peak_s >= DIFF_PEAK_MIN {
                    // 平台证据: 某通道中心盘 (r<=1) 均值高且与相邻环
                    // (1<r<=2) 均值近齐平
                    let mut evidence = false;
                    for c in 0..3 {
                        let (mut dsum, mut dn, mut rsum, mut rn) = (0f64, 0i32, 0f64, 0i32);
                        for i in 0..e.len() {
                            let r = r_of[i];
                            if r <= 1.0 {
                                dsum += e[i][c];
                                dn += 1;
                            } else if r <= 2.0 {
                                rsum += e[i][c];
                                rn += 1;
                            }
                        }
                        if dn > 0 && rn > 0 {
                            let dm = dsum / dn as f64;
                            let rm = rsum / rn as f64;
                            if dm >= DIFF_CHAN_MIN && dm >= DIFF_PLAT * rm {
                                evidence = true;
                            }
                        }
                    }
                    if evidence {
                        // 大环带分数 (团块自身外围颜色)
                        let (mut ws, mut wc) = (0f64, [0f64; 3]);
                        for i in 0..e.len() {
                            let r = r_of[i];
                            if r >= DIFF_WING.0 && r <= DIFF_WING.1 {
                                ws += s_of[i];
                                for c in 0..3 {
                                    wc[c] += e[i][c];
                                }
                            }
                        }
                        if ws > 0.0 {
                            let fd = [wc[0] / ws, wc[1] / ws, wc[2] / ws];
                            if fd.iter().all(|&v| v > 0.02 && v < 0.96) {
                                let mut touched: Vec<usize> = Vec::new();
                                for _ in 0..4 {
                                    for i in 0..e.len() {
                                        if r_of[i] > DIFF_R {
                                            continue;
                                        }
                                        let sc = e[i][0] + e[i][1] + e[i][2];
                                        if sc <= 0.08 * peak_s {
                                            continue;
                                        }
                                        for c in 0..3 {
                                            let pred = fd[c] * sc;
                                            if pred > 0.05 && e[i][c] < TOL * pred {
                                                e[i][c] = pred;
                                                touched.push(i);
                                            }
                                        }
                                    }
                                }
                                if !touched.is_empty() {
                                    touched.sort_unstable();
                                    touched.dedup();
                                    stats.diffuse_px += touched.len() as i32;
                                    stats.diffuse_blobs += 1;
                                    dirty = true;
                                    for &i in &touched {
                                        let iy = i / wsz;
                                        let ix = i % wsz;
                                        let gy = cy - WIN + iy as i32 - sy0;
                                        let gx = cx - WIN + ix as i32;
                                        let j = (gy as usize) * wu + gx as usize;
                                        for c in 0..3 {
                                            bands[c][j] = (e[i][c] + bgv[c]) as f32;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                continue;
            }
            if f_opt.is_none() {
                sk_wing += 1;
                continue;
            }
            let f = f_opt.unwrap();
            let mut touched: Vec<usize> = Vec::new();
            // ---- v3.1.3 级联步: 逐通道内剖面由外向内恢复 ----
            let mut cas_changed = false;
            if cascade_on && !cas_blocked {
                let (ox, oy, q, theta) = core_geometry(&s_of, &r_of, wsz, WIN, peak_s);
                let re = ellip_radius(ox, oy, q, theta, wsz, WIN);
                let bidx: Vec<usize> = re
                    .iter()
                    .map(|&r| ((r / 0.5) as usize).min(PROF_NB - 1))
                    .collect();
                // 先逐通道算目标剖面 (不改 e), 再统一应用。
                let mut tgts: [[f64; CAS_BINS]; 3] = [[0.0; CAS_BINS]; 3];
                let mut profs: [[f64; PROF_NB]; 3] = [[0.0; PROF_NB]; 3];
                let mut chan_ok = [false; 3];
                for c in 0..3 {
                    let ch: Vec<f64> = e.iter().map(|p| p[c]).collect();
                    let prof = prof_median(&ch, &re);
                    profs[c] = prof;
                    if !(prof[6] > 0.0 && (0..6).all(|b| prof[b] > 0.0)) {
                        continue;
                    }
                    // G1 锚点健全门: 本核中心/翼比不得比群体聚合形
                    // 状 (npop[c][0] = p75 的 prof[0]/prof[6]) 低 4 倍
                    // 以上——低者是延展亮结构 (锚点本身是亮源的一部
                    // 分), 链式外推会爆炸, 整通道跳过。
                    if prof[0] < 0.25 * npop[c][0] * prof[6] {
                        continue;
                    }
                    // 由外向内走链: 以 bin6 为初始可信锚, 每步以群体
                    // 比值预测内层 bin; 观测 >= CAS_TRIG*预测 视为干
                    // 净并重新锚定, 否则该 bin 被压平, 目标=链预测。
                    let mut tgt = [0f64; CAS_BINS];
                    let mut trusted = prof[6];
                    for b in (0..CAS_BINS).rev() {
                        let pred = trusted * ratios[c][b];
                        if prof[b] >= CAS_TRIG * pred {
                            tgt[b] = prof[b];
                            trusted = prof[b];
                        } else {
                            tgt[b] = pred;
                            trusted = pred;
                        }
                    }
                    tgt[0] = tgt[0].min(CAS_CAP01 * tgt[1]);
                    for b in 0..CAS_BINS {
                        tgt[b] = tgt[b].min(3.0 * prof[b]);
                    }
                    tgts[c] = tgt;
                    chan_ok[c] = true;
                }
                // G2 总量帽: 级联新增通量 (三通道, bin 像素数加权) 不
                // 得超过观测核通量 (r<=6) 的 75%——只补被削掉的部
                // 分; 超限则全部 delta 等比缩放。
                let mut added = 0f64;
                let mut obs_flux = 0f64;
                for i in 0..e.len() {
                    if r_of[i] <= R_APPLY {
                        obs_flux += s_of[i];
                    }
                    let b = bidx[i];
                    if b < CAS_BINS {
                        for c in 0..3 {
                            if chan_ok[c] {
                                let d = tgts[c][b] - profs[c][b];
                                if d > 0.0 {
                                    added += d;
                                }
                            }
                        }
                    }
                }
                let scale = if added > 0.75 * obs_flux && added > 0.0 {
                    0.75 * obs_flux / added
                } else {
                    1.0
                };
                let mut ctouched: Vec<usize> = Vec::new();
                for c in 0..3 {
                    if !chan_ok[c] {
                        continue;
                    }
                    for b in 0..CAS_BINS {
                        let delta = (tgts[c][b] - profs[c][b]) * scale;
                        if delta > 0.0 {
                            for i in 0..e.len() {
                                if bidx[i] == b {
                                    e[i][c] += delta;
                                    ctouched.push(i);
                                }
                            }
                        }
                    }
                }
                if !ctouched.is_empty() {
                    ctouched.sort_unstable();
                    ctouched.dedup();
                    stats.cascade_px += ctouched.len() as i32;
                    stats.cascade_cores += 1;
                    cas_changed = true;
                    touched.extend_from_slice(&ctouched);
                }
            }
            // 级联改动后刷新 S/峰值 (抬升门限口径)
            let peak_s = if cas_changed {
                let (_s2, p2) = s_and_peak(&e);
                p2
            } else {
                peak_s
            };
            // ---- v3.1.2 抬升 (原样): 只增补齐 ----
            // 前 4 轮以 TOL 为触发容差 (挡色差 PSF/噪声级亏损), 末轮
            // 对已判定削顶的核做收尾精确化 (tol=1.0, 只增补到恰
            // f_c*S), 消除容差带的残余色偏 (§22 夹具标定)。
            for it in 0..5 {
                let tol = if it < 4 { TOL } else { 1.0 };
                for i in 0..e.len() {
                    if r_of[i] > R_APPLY {
                        continue;
                    }
                    let sc = e[i][0] + e[i][1] + e[i][2];
                    if sc <= 0.08 * peak_s {
                        continue;
                    }
                    for c in 0..3 {
                        let pred = f[c] * sc;
                        if pred > 0.05 && e[i][c] < tol * pred {
                            e[i][c] = pred;
                            touched.push(i);
                        }
                    }
                }
            }
            if touched.is_empty() {
                continue;
            }
            touched.sort_unstable();
            touched.dedup();
            stats.lift_px += touched.len() as i32;
            stats.lift_cores += 1;
            dirty = true;
            for &i in &touched {
                let iy = i / wsz;
                let ix = i % wsz;
                let gy = cy - WIN + iy as i32 - sy0;
                let gx = cx - WIN + ix as i32;
                let j = (gy as usize) * wu + gx as usize;
                for c in 0..3 {
                    bands[c][j] = (e[i][c] + bgv[c]) as f32;
                }
            }
            // 注: 同带内后续核窗口若与已改像素重叠, 读到的是 bands 内
            // 已更新值 (NMS 间距 14 > 作用直径 13, 核心互不重叠, 翼部
            // 只读不写, 故无相互污染)。
        }
        if dbg && (sk_excl + sk_compact + sk_wing + sk_frac + sk_flat) > 0 {
            eprintln!(
                "[starcores] band y0={} skips: excl={} compact={} wing={} frac={} flat={}",
                y0, sk_excl, sk_compact, sk_wing, sk_frac, sk_flat
            );
        }
        if dirty {
            let rows = y1 - y0;
            for c in 0..3 {
                let off = ((y0 - sy0) * w) as usize;
                st.write_band_f(
                    p_img[c],
                    y0,
                    &bands[c][off..off + (rows * w) as usize],
                    rows,
                )?;
            }
        }
    }
    Ok(stats)
}

// ================= v3.1.4 堆栈域多尺度色度管理 =================

pub struct ChromaStats {
    pub adjusted_px: i64,
}

/// 色度金字塔收缩增益表 (σ = 1.5/3/6/12/24 + 基底)。增益 = 该尺度色度
/// 保留比例; 0 档为现行定版值 (F1f/simE), 1..3 档整体下调, 其中 σ≥12 的
/// 大尺度两带与基底下调最多: 该两带只改"色斑"(M2 mottle, σ4–32 的 R−G/B−G
/// 起伏), 下调越多越接近"背景色度中性化", 代价是弱化真实的大尺度色彩
/// 变化 (银河尘埃带偏红等)。预设值为按增益比例的推算起点, 需用 selfcheck
/// 的 mottle / chroma_hf 实测挑档, 不是已验证最优。
pub fn chroma_gains(level: i32) -> [f32; 5] {
    // v68.27 扫描旋钮: SF_CHROMA_GAINS="g0,g1,g2,g3,g4" 覆盖增益表
    // (回 v68.26: "0.03,0.15,0.45,0.80,0.82")。
    if let Ok(v) = std::env::var("SF_CHROMA_GAINS") {
        let parts: Vec<f32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if parts.len() == 5 {
            return [parts[0], parts[1], parts[2], parts[3], parts[4]];
        }
    }
    // v68.42 M45 线定版: 深空档 0 档增益弱化 (stage alpha 0.75
    // 等效表)。色度收缩破矩阵噪声负相关抵消, 亮度 hp 被抬
    // +28% (stage 归因 4_mw->5_chroma disp_hp 10.58->13.53);
    // 弱化后色噪由显示域 chroma_smooth 兜底, 与 cubic/B19/
    // 频带再平衡组合达 Siril 同档。SF_CHROMA_GAINS 可覆盖回旧表
    // "0.10,0.30,0.60,0.88,0.90"; 地景档不变。
    if level == 0 && tone_deepsky() {
        return [0.325, 0.475, 0.70, 0.91, 0.925];
    }
    match level {
        1 => [0.03, 0.12, 0.38, 0.72, 0.74],
        2 => [0.02, 0.09, 0.30, 0.62, 0.64],
        3 => [0.02, 0.06, 0.22, 0.50, 0.52],
        _ => [0.10, 0.30, 0.60, 0.88, 0.90], // v68.27 弱化基线档还色度 (旧表 SF_CHROMA_GAINS="0.03,0.15,0.45,0.80,0.82")
    }
}

/// 背景色度治理 (BGNOISE 诊断 §4 立项, 成品域实验 F1f/simE 定版带表):
/// 对 R−G、B−G 两个色度场做 5 级高斯金字塔收缩, 只改 R/B 平面,
/// G 与亮度结构零改动。带增益 [0.03, 0.15, 0.45, 0.80, 0.82]
/// (σ = 1.5/3/6/12/24), 基底 (≥24px 与全局色度 DC) 增益 0.82 且
/// DC 保留 (newC 以 dc 为锚)。小尺度三带 (≤6px) 由羽化保护权重 w
/// 调制 (factor = g + (1−g)·w): w 来自亮度高通掩膜 (lum − box33 >
/// 5σ, 膨胀 2) ∪ 参考星盘 (半径随星流量 6..16px), 高斯 σ3 羽化;
/// 大尺度两带与基底不调制 (平滑色度场在孔径测光的盘/环采样中自相
/// 抵消, 调制反而引入边界色斑 — 成品域实测)。硬掩膜与未平滑 SNR
/// 权重均已在成品域实验中证伪 (边界色斑 / 权重噪声反噬), 不用。
/// v3.1.6 线四: 色度单通道施加 (自 chroma_manage_s 抽出, 运算逐字
/// 不变)。blurs = [σ1.5, σ3, σ6, σ12, σ24] 五级高斯 (b1..b5)。
#[allow(clippy::too_many_arguments)]
fn chroma_apply(
    chan: &mut [f32],
    c: &[f32],
    blurs: &[Vec<f32>; 5],
    dcc: f32,
    wgt: &[f32],
    ex: &[f32],
    has_ex: bool,
    w: i32,
    sy0: i32,
    y0: i32,
    y1: i32,
    count: bool,
    gains: &[f32; 5],
) -> i64 {
    let gn = *gains;
    // v68.28: 色度豁免阈值。旧 mk<=0 精确零才豁免: guided 把脊线带地面
    // 像素从 0 抬到微正后整片失去豁免, 色度收缩经全局统计放大成地面
    // 漂移 (审计 §2.4: chroma_managed_px 22.38M->24.21M, 成片差在蒙版
    // 差为 0 的底部最大)。v2 放宽到 mk<=0.05 (过渡带下沿仍算地面豁免);
    // SF_CHROMA_EXEMPT_THR 覆盖, SF_MASK_V2=0 回 0 逐字节。
    let exempt_thr: f32 = std::env::var("SF_CHROMA_EXEMPT_THR")
        .ok().and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite())
        .unwrap_or(if crate::skymask::mask_v2_enabled() { 0.05 } else { 0.0 })
        .clamp(0.0, 0.5);
    let base_gain: f32 = gn[4];
    let wu = w as usize;
    let mut adjusted = 0i64;
    // 本带色度噪声的稳健 σ (抽样 MAD)。
    let tol = {
        let mut dev: Vec<f32> = Vec::new();
        for y in y0..y1 {
            let base = ((y - sy0) * w) as usize;
            for x in (0..wu).step_by(4) {
                dev.push((c[base + x] - blurs[0][base + x]).abs());
            }
        }
        if dev.is_empty() {
            0.0
        } else {
            let mid = dev.len() / 2;
            let m = *dev.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            1.5 * 1.4826 * m
        }
    };
    for y in y0..y1 {
        let base = ((y - sy0) * w) as usize;
        for x in 0..wu {
            let j = base + x;
            if has_ex && ex[j] <= exempt_thr {
                continue;
            }
            let wv = wgt[j];
            let mut nc = dcc + (blurs[4][j] - dcc) * base_gain;
            nc += (c[j] - blurs[0][j]) * (gn[0] + (1.0 - gn[0]) * wv);
            nc += (blurs[0][j] - blurs[1][j]) * (gn[1] + (1.0 - gn[1]) * wv);
            nc += (blurs[1][j] - blurs[2][j]) * (gn[2] + (1.0 - gn[2]) * wv);
            nc += (blurs[2][j] - blurs[3][j]) * gn[3];
            nc += (blurs[3][j] - blurs[4][j]) * gn[4];
            // v67.4.14: 收缩只许把色度拉向中性, 不许明显越过。
            // 粗尺度层会把亮星/流星自身的色度能量摊给周围像素: 星周
            // R/B 被压到 0 (黑环/绿环), 流星周围出现紫色光晕。容差
            // 取本带色度噪声水平, 亮星保护区内收到 0。
            let t = tol * (1.0 - wv.clamp(0.0, 1.0));
            nc = nc.clamp(c[j].min(dcc) - t, c[j].max(dcc) + t);
            let d = nc - c[j];
            chan[j] += d;
            if count && d.abs() > 1e-5 {
                adjusted += 1;
            }
        }
    }
    adjusted
}

/// 色度金字塔模糊 worker 限额，按条带尺寸和可用内存约束并发。
fn chroma_blur_worker_limit(requested: usize, strip_pixels: usize, available_mb: i64) -> usize {
    let requested = requested.max(1).min(4);
    // 每个 worker 的高斯模糊至少需要两份 FP32 条带缓冲，另留 8 MiB 余量。
    let per_worker = 8u64 * 1024 * 1024 + (strip_pixels as u64).saturating_mul(8);
    let budget_mb = if available_mb > 0 { (available_mb / 10).clamp(32, 128) as u64 } else { 64 };
    let by_memory = ((budget_mb * 1024 * 1024) / per_worker).max(1) as usize;
    requested.min(by_memory).max(1)
}

fn chroma_available_mb() -> i64 {
    if let Ok(contents) = std::fs::read_to_string("/proc/meminfo") {
        for line in contents.lines() {
            if let Some(value) = line.strip_prefix("MemAvailable:") {
                return value.trim().trim_end_matches("kB").trim().parse::<i64>().unwrap_or(0) / 1024;
            }
        }
    }
    0
}

pub fn chroma_manage_s(
    st: &mut BandStore,
    img: [i32; 3],
    stars: &[Star],
    w: i32,
    h: i32,
    p_exempt: i32, // >=0: 该 F32 掩膜平面 <=豁免阈值的像素豁免 (地景冻结地面, v68.28 阈值见 chroma_apply)
    threads: usize, // v3.1.6 线四: 条带内并行 worker 数 (1 = 串行同路径)
    nr_level: i32, // 彩噪收缩档位: 0 = 标准 (现行增益表, 逐字节不变), 1..3 = 渐强
) -> PRes<ChromaStats> {
    let gains = chroma_gains(nr_level);
    let strip_rows: i32 = if grid_scale() > 1.0 { 128 } else { 256 };
    let halo: i32 = gsi(96);
    const SIGMAS: [f64; 5] = [1.5, 3.0, 6.0, 12.0, 24.0];
    let wu = w as usize;

    // ---- 相位 0: 全局色度 DC ----
    let mut sums = [0f64; 3];
    for y0 in (0..h).step_by(512) {
        let y1 = (y0 + 512).min(h);
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, img[c], w, y0, y1 - y0)?;
        }
        for y in 0..(y1 - y0) as usize {
            let base = y * wu;
            for x in 0..wu {
                sums[0] += bands[0][base + x] as f64;
                sums[1] += bands[1][base + x] as f64;
                sums[2] += bands[2][base + x] as f64;
            }
        }
    }
    let npx = (w as f64) * (h as f64);
    let dc = [
        ((sums[0] - sums[1]) / npx) as f32,
        ((sums[2] - sums[1]) / npx) as f32,
    ];

    // ---- 相位 1: 带式金字塔收缩 ----
    let mut adjusted: i64 = 0;
    for y0 in (0..h).step_by(strip_rows as usize) {
        let y1 = (y0 + strip_rows).min(h);
        let sy0 = (y0 - halo).max(0);
        let sy1 = (y1 + halo).min(h);
        let srows = sy1 - sy0;
        let sn = (srows * w) as usize;
        let strip_threads = chroma_blur_worker_limit(threads, sn, chroma_available_mb());
        let mut br = band_f(st, img[0], w, sy0, srows)?;
        let bg = band_f(st, img[1], w, sy0, srows)?;
        let mut bb = band_f(st, img[2], w, sy0, srows)?;
        let ex = if p_exempt >= 0 {
            band_f(st, p_exempt, w, sy0, srows)?
        } else {
            Vec::new()
        };
        // 保护权重: 亮度高通掩膜 ∪ 参考星盘, σ3 羽化。掩膜阈值 σ0
        // 按带估计 (与成品域实验口径一致): 全图单一 σ0 会被亮带
        // 抬高/暗带压低, 实测保护权重覆盖率比实验口径多 ~50%,
        // 背景收缩被过度抑制 (run314d 分解定位, §25)。膨胀用十字
        // 两次 (曼哈顿 2) 而非切比雪夫 5×5, 同为覆盖率口径。
        let wgt = {
            let mut lum = vec![0f32; sn];
            for j in 0..sn {
                lum[j] = 0.299 * br[j] + 0.587 * bg[j] + 0.114 * bb[j];
            }
            let blur = box_blur(&lum, w, srows, gsi(16));
            let s0 = {
                let mut samp: Vec<f32> = Vec::new();
                for y in y0..y1 {
                    let base = ((y - sy0) * w) as usize;
                    let mut x = 0usize;
                    while x < wu {
                        samp.push(lum[base + x] - blur[base + x]);
                        x += 4;
                    }
                }
                samp.sort_by(|a, b| a.total_cmp(b));
                let med = samp[samp.len() / 2];
                let mut dev: Vec<f32> = samp.iter().map(|v| (v - med).abs()).collect();
                dev.sort_by(|a, b| a.total_cmp(b));
                (1.4826 * dev[dev.len() / 2] as f64) as f32
            }
            .max(1e-6);
            let mut mask = vec![0f32; sn];
            for j in 0..sn {
                if lum[j] - blur[j] > 5.0 * s0 {
                    mask[j] = 1.0;
                }
            }
            drop(lum);
            drop(blur);
            let mut mask = mask;
            for _ in 0..gsi(2) {
                mask = dilate_cross(&mask, w, srows);
            }
            for s in stars {
                if s.value <= 100.0 {
                    continue;
                }
                let r = gs((6.0 + 4.0 * (s.value as f64 / 100.0).log10()).clamp(6.0, 16.0));
                let cx = s.x as f64;
                let cy = s.y as f64;
                let ya = ((cy - r).floor() as i32).max(sy0);
                let yb = ((cy + r).ceil() as i32).min(sy1 - 1);
                if yb < ya {
                    continue;
                }
                let xa = ((cx - r).floor() as i32).max(0);
                let xb = ((cx + r).ceil() as i32).min(w - 1);
                for yy in ya..=yb {
                    let dy = yy as f64 - cy;
                    let row = ((yy - sy0) * w) as usize;
                    for xx in xa..=xb {
                        let dx = xx as f64 - cx;
                        if dx * dx + dy * dy <= r * r {
                            mask[row + xx as usize] = 1.0;
                        }
                    }
                }
            }
            gauss_blur_sep(&mask, w, srows, gs(3.0))
        };
        // 两色度通道处理 (R 通道顺带统计调整像素数)。
        // v3.1.6 线四并行化 (逐字节等值): 条带之间保持串行 — 后一
        // 条带的 halo 读到的是前一条带已写回的 R/B (串行传播语义
        // 是现行产物的一部分, 不动); 条带之内, 两通道的 c 与十个
        // 金字塔模糊均为纯函数 (只读 c/原带), 并行计算后按固定序
        // 收集; 施加按通道拆两任务 (写不相交的 br/bb)。任一像素
        // 的算术与串行逐字相同。
        let mut c_r = vec![0f32; sn];
        let mut c_b = vec![0f32; sn];
        for j in 0..sn {
            c_r[j] = br[j] - bg[j];
            c_b[j] = bb[j] - bg[j];
        }
        let (blurs_r, blurs_b): ([Vec<f32>; 5], [Vec<f32>; 5]) = if strip_threads > 1 {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let next = AtomicUsize::new(0);
            let done: std::sync::Mutex<Vec<(usize, Vec<f32>)>> = std::sync::Mutex::new(Vec::new());
            let next_ref = &next;
            let done_ref = &done;
            let cr_ref = &c_r;
            let cb_ref = &c_b;
            std::thread::scope(|sc| {
                for _ in 0..strip_threads.min(10) {
                    sc.spawn(move || loop {
                        let t = next_ref.fetch_add(1, Ordering::Relaxed);
                        if t >= 10 {
                            break;
                        }
                        let src = if t < 5 { cr_ref } else { cb_ref };
                        let v = gauss_blur_sep(src, w, srows, gs(SIGMAS[t % 5]));
                        done_ref.lock().unwrap_or_else(|e| e.into_inner()).push((t, v));
                    });
                }
            });
            let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
            done.sort_by_key(|(t, _)| *t);
            let mut it = done.into_iter().map(|(_, v)| v);
            let br5: [Vec<f32>; 5] = [it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap()];
            let bb5: [Vec<f32>; 5] = [it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap()];
            (br5, bb5)
        } else {
            (
                [
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[0])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[1])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[2])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[3])),
                    gauss_blur_sep(&c_r, w, srows, gs(SIGMAS[4])),
                ],
                [
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[0])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[1])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[2])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[3])),
                    gauss_blur_sep(&c_b, w, srows, gs(SIGMAS[4])),
                ],
            )
        };
        let has_ex = p_exempt >= 0;
        if strip_threads > 1 {
            let br_ref = &blurs_r;
            let bb_ref = &blurs_b;
            let cr_ref = &c_r;
            let cb_ref = &c_b;
            let wgt_ref = &wgt;
            let ex_ref = &ex;
            let (mut br_m, mut bb_m) = (std::mem::take(&mut br), std::mem::take(&mut bb));
            let (adj_r, adj_b) = std::thread::scope(|sc| {
                let h1 = sc.spawn(move || {
                    let a = chroma_apply(&mut br_m, cr_ref, br_ref, dc[0], wgt_ref, ex_ref, has_ex, w, sy0, y0, y1, true, &gains);
                    (a, br_m)
                });
                let h2 = sc.spawn(move || {
                    let a = chroma_apply(&mut bb_m, cb_ref, bb_ref, dc[1], wgt_ref, ex_ref, has_ex, w, sy0, y0, y1, false, &gains);
                    (a, bb_m)
                });
                (h1.join().unwrap(), h2.join().unwrap())
            });
            adjusted += adj_r.0 + adj_b.0;
            br = adj_r.1;
            bb = adj_b.1;
        } else {
            adjusted += chroma_apply(&mut br, &c_r, &blurs_r, dc[0], &wgt, &ex, has_ex, w, sy0, y0, y1, true, &gains);
            let _ = chroma_apply(&mut bb, &c_b, &blurs_b, dc[1], &wgt, &ex, has_ex, w, sy0, y0, y1, false, &gains);
        }
        let rows = y1 - y0;
        let off = ((y0 - sy0) * w) as usize;
        let cnt = (rows * w) as usize;
        st.write_band_f(img[0], y0, &br[off..off + cnt], rows)?;
        st.write_band_f(img[2], y0, &bb[off..off + cnt], rows)?;
    }
    Ok(ChromaStats {
        adjusted_px: adjusted,
    })
}

#[cfg(test)]
mod chroma_nr_tests {
    use super::*;

    #[test]
    fn gains_level0_is_baseline_and_levels_are_monotone() {
        assert_eq!(chroma_gains(0), [0.10, 0.30, 0.60, 0.88, 0.90]); // v68.27 基线档弱化
        assert_eq!(chroma_gains(-5), chroma_gains(0));
        assert_eq!(chroma_gains(99), chroma_gains(0));
        for lv in 1..=3 {
            let (a, b) = (chroma_gains(lv - 1), chroma_gains(lv));
            for k in 0..5 {
                assert!(b[k] <= a[k] + 1e-9, "level {} band {} not tighter", lv, k);
            }
        }
    }
}

#[cfg(test)]
mod spike_fast_tests {
    use super::*;
    use crate::store::F32;

    struct Lcg(u64);
    impl Lcg {
        fn u(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
        }
    }

    fn run(f: fn(&mut BandStore, [i32; 3], i32, i32, i32) -> PRes<i32>, planes: &[Vec<f32>; 3], w: i32, h: i32, tag: &str)
        -> (i32, [Vec<f32>; 3]) {
        let dir = std::env::temp_dir().join(format!("sf_spike_{}_{}", std::process::id(), tag));
        std::fs::create_dir_all(&dir).unwrap();
        let mut st = BandStore::new(&dir, "t", w, h).unwrap();
        let mut ids = [-1i32; 3];
        for c in 0..3 {
            ids[c] = st.alloc(F32).unwrap();
            let mut y0 = 0;
            while y0 < h {
                let rows = 256.min(h - y0);
                st.write_band_f(ids[c], y0, &planes[c][(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 256;
            }
        }
        let n = f(&mut st, ids, -1, w, h).unwrap();
        let mut out = [vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize]];
        for c in 0..3 {
            let mut y0 = 0;
            while y0 < h {
                let rows = 256.min(h - y0);
                st.read_band_f(ids[c], y0, &mut out[c][(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 256;
            }
        }
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
        (n, out)
    }

    #[test]
    fn fast_prefilter_is_bit_identical_to_reference() {
        let (w, h) = (700i32, 600i32); // 跨 3 个 256 行带, 含边缘
        let mut r = Lcg(12345);
        let mut planes: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            planes[c] = (0..(w * h) as usize).map(|_| 0.05 + 0.01 * (r.u() - 0.5)).collect();
        }
        // 平滑星点 (邻居同步抬升) + 单通道热点 + 去马赛克式小十字 + 边缘热点
        for k in 0..60 {
            let (cx, cy) = ((r.u() * (w as f32 - 8.0)) as i32 + 4, (r.u() * (h as f32 - 8.0)) as i32 + 4);
            for dy in -3..=3i32 {
                for dx in -3..=3i32 {
                    let a = 0.4 * (-((dx * dx + dy * dy) as f32) / 2.0).exp();
                    for c in 0..3 {
                        planes[c][((cy + dy) * w + cx + dx) as usize] += a;
                    }
                }
            }
            let c = k % 3;
            let (hx, hy) = ((r.u() * (w as f32 - 4.0)) as i32 + 2, (r.u() * (h as f32 - 4.0)) as i32 + 2);
            planes[c][(hy * w + hx) as usize] += 0.3 + r.u();
            if k % 2 == 0 {
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    planes[c][((hy + dy) * w + hx + dx) as usize] += 0.08;
                }
            }
        }
        for &(x, y, c) in &[(0, 0, 0usize), (w - 1, 0, 1), (0, h - 1, 2), (w - 1, h - 1, 0), (5, 255, 1), (5, 256, 1), (9, 511, 2)] {
            planes[c][(y * w + x) as usize] += 0.7;
        }
        let t0 = std::time::Instant::now();
        let (n_ref, ref_out) = run(clean_spikes_s_reference_wrapper, &planes, w, h, "ref");
        let t_ref = t0.elapsed().as_secs_f64();
        let t1 = std::time::Instant::now();
        let (n_new, new_out) = run(clean_spikes_s_wrapper, &planes, w, h, "new");
        eprintln!("尖峰清理耗时: 原实现 {:.2}s, 快速否决 {:.2}s", t_ref, t1.elapsed().as_secs_f64());
        assert!(n_ref > 20, "测试夹具应当触发足够多替换, 实际 {}", n_ref);
        assert_eq!(n_ref, n_new);
        for c in 0..3 {
            assert!(
                ref_out[c].iter().zip(new_out[c].iter()).all(|(a, b)| a.to_bits() == b.to_bits()),
                "通道 {} 输出与原实现不逐位一致",
                c
            );
        }
    }

    fn clean_spikes_s_reference_wrapper(st: &mut BandStore, p: [i32; 3], pr: i32, w: i32, h: i32) -> PRes<i32> {
        clean_spikes_s_reference(st, p, pr, w, h)
    }
    fn clean_spikes_s_wrapper(st: &mut BandStore, p: [i32; 3], pr: i32, w: i32, h: i32) -> PRes<i32> {
        clean_spikes_s(st, p, pr, w, h)
    }
}

#[cfg(test)]
mod meteor_veto_tests {
    #[test]
    fn disc_mask_band_covers_disc_only_in_band() {
        let (w, y0, rows) = (40, 10, 8);
        let m = super::disc_mask_band(&[(20.0, 14.0, 3.0), (5.0, 100.0, 4.0)], w, y0, rows);
        assert!(m[((14 - y0) * w + 20) as usize]);
        assert!(!m[((14 - y0) * w + 26) as usize]);
        // 第二个圆在带外, 不应有任何覆盖
        assert!(!m[((10 - y0) * w + 5) as usize]);
        assert_eq!(m.iter().filter(|&&b| b).count() > 20, true);
    }

    use super::*;
    use crate::store::{F32, U8};

    fn write_plane(st: &mut BandStore, id: i32, p: &[f32], w: i32, h: i32) {
        let mut y0 = 0;
        while y0 < h {
            let rows = 128.min(h - y0);
            st.write_band_f(id, y0, &p[(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
            y0 += 128;
        }
    }

    /// 错位星点 (max≫mean 的小团) 被否决圆盘保护; 远处的线状瞬变仍被融合。
    #[test]
    fn star_veto_protects_stars_but_keeps_meteor_line() {
        let (w, h) = (400i32, 400i32);
        let n = (w * h) as usize;
        let mean = vec![0.05f32; n];
        let mut mx = mean.clone();
        for y in 98..103 {
            for x in 98..103 {
                mx[(y * w + x) as usize] = 0.5; // 星点: 5×5 团
            }
        }
        for x in 200..260 {
            for y in 299..302 {
                mx[(y * w + x) as usize] = 0.5; // 流星: 3 px 宽线
            }
        }
        let bgp = vec![0.05f32; n];
        let run = |veto: &[(f32, f32, f32)], tag: &str| -> Vec<f32> {
            let dir = std::env::temp_dir().join(format!("sf_mv_{}_{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let mut st = BandStore::new(&dir, "t", w, h).unwrap();
            let mut pm = [0i32; 3];
            let mut px = [0i32; 3];
            let mut pb = [0i32; 3];
            for c in 0..3 {
                pm[c] = st.alloc(F32).unwrap();
                px[c] = st.alloc(F32).unwrap();
                pb[c] = st.alloc(F32).unwrap();
                write_plane(&mut st, pm[c], &mean, w, h);
                write_plane(&mut st, px[c], &mx, w, h);
                write_plane(&mut st, pb[c], &bgp, w, h);
            }
            let pc = st.alloc(U8).unwrap();
            let full = vec![255u8; n];
            let mut y0 = 0;
            while y0 < h {
                let rows = 128.min(h - y0);
                st.write_band_b(pc, y0, &full[(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 128;
            }
            let pch = st.alloc_zeroed(U8).unwrap();
            blend_meteor_cov_s(&mut st, pm, px, pc, pb, pch, w, h, 0.005, veto, -1, 0.0, -1, 0.0, 16).unwrap();
            let mut out = vec![0f32; n];
            let mut y0 = 0;
            while y0 < h {
                let rows = 128.min(h - y0);
                st.read_band_f(pm[1], y0, &mut out[(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 128;
            }
            drop(st);
            let _ = std::fs::remove_dir_all(&dir);
            out
        };
        let star = (100 * w + 100) as usize;
        let line = (300 * w + 230) as usize;
        let no_veto = run(&[], "a");
        assert!(no_veto[star] > 0.4, "无否决时星点应被融合 (前提): {}", no_veto[star]);
        assert!(no_veto[line] > 0.4);
        let with = run(&[(100.0, 100.0, 8.0)], "b");
        assert!((with[star] - 0.05).abs() < 1e-6, "星点应保持原值: {}", with[star]);
        assert!(with[line] > 0.4, "流星线应仍被注入: {}", with[line]);
    }

    /// 纯天空像素: 仅略超旧阈值的小团 (≈7σ) 被加严规则挡掉; 关闭规则时仍会注入。
    #[test]
    fn sky_strict_blocks_marginal_sky_spikes() {
        let (w, h) = (200i32, 200i32);
        let n = (w * h) as usize;
        let mean = vec![0.005f32; n];
        let mut mx = mean.clone();
        for y in 98..103 {
            for x in 98..103 {
                mx[(y * w + x) as usize] = 0.04; // 超出 0.035 = 7σ (σ=0.005)
            }
        }
        let bgp = mean.clone();
        let run = |sky: f32, tag: &str| -> f32 {
            let dir = std::env::temp_dir().join(format!("sf_sky_{}_{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let mut st = BandStore::new(&dir, "t", w, h).unwrap();
            let mut pm = [0i32; 3];
            let mut px = [0i32; 3];
            let mut pb = [0i32; 3];
            for c in 0..3 {
                pm[c] = st.alloc(F32).unwrap();
                px[c] = st.alloc(F32).unwrap();
                pb[c] = st.alloc(F32).unwrap();
                write_plane(&mut st, pm[c], &mean, w, h);
                write_plane(&mut st, px[c], &mx, w, h);
                write_plane(&mut st, pb[c], &bgp, w, h);
            }
            let pc = st.alloc(U8).unwrap();
            let full = vec![255u8; n];
            st.write_band_b(pc, 0, &full[..(128 * w) as usize], 128).unwrap();
            st.write_band_b(pc, 128, &full[(128 * w) as usize..], h - 128).unwrap();
            let pch = st.alloc_zeroed(U8).unwrap();
            blend_meteor_cov_s(&mut st, pm, px, pc, pb, pch, w, h, 0.005, &[], -1, sky, -1, 0.0, 16).unwrap();
            let mut out = vec![0f32; n];
            st.read_band_f(pm[1], 0, &mut out[..(128 * w) as usize], 128).unwrap();
            st.read_band_f(pm[1], 128, &mut out[(128 * w) as usize..], h - 128).unwrap();
            drop(st);
            let _ = std::fs::remove_dir_all(&dir);
            out[(100 * w + 100) as usize]
        };
        assert!(run(0.0, "off") > 0.03, "关闭加严时应注入 (前提)");
        assert!((run(8.0, "on") - 0.005).abs() < 1e-6, "加严后应保持天空值");
    }

    /// 纯天空像素: 超出量相对"自身帧间σ"过小 (噪声尾/抖动像素) 被挡; 真正的单帧尖峰 (自身σ小) 保留。
    #[test]
    fn sky_ratio_blocks_noisy_pixels_but_keeps_single_frame_spike() {
        let (w, h) = (200i32, 200i32);
        let n = (w * h) as usize;
        let mean = vec![0.005f32; n];
        let mut mx = mean.clone();
        for y in 98..103 {
            for x in 98..103 {
                mx[(y * w + x) as usize] = 0.07; // 超出 0.065 = 13σ(全局 0.005), 过 8σ 门
            }
        }
        let bgp = mean.clone();
        let run = |sig_val: f32, tag: &str| -> f32 {
            let dir = std::env::temp_dir().join(format!("sf_skyr_{}_{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let mut st = BandStore::new(&dir, "t", w, h).unwrap();
            let mut pm = [0i32; 3];
            let mut px = [0i32; 3];
            let mut pb = [0i32; 3];
            for c in 0..3 {
                pm[c] = st.alloc(F32).unwrap();
                px[c] = st.alloc(F32).unwrap();
                pb[c] = st.alloc(F32).unwrap();
                write_plane(&mut st, pm[c], &mean, w, h);
                write_plane(&mut st, px[c], &mx, w, h);
                write_plane(&mut st, pb[c], &bgp, w, h);
            }
            let ps = st.alloc(F32).unwrap();
            write_plane(&mut st, ps, &vec![sig_val; n], w, h);
            let pc = st.alloc(U8).unwrap();
            let full = vec![255u8; n];
            st.write_band_b(pc, 0, &full[..(128 * w) as usize], 128).unwrap();
            st.write_band_b(pc, 128, &full[(128 * w) as usize..], h - 128).unwrap();
            let pch = st.alloc_zeroed(U8).unwrap();
            blend_meteor_cov_s(&mut st, pm, px, pc, pb, pch, w, h, 0.005, &[], -1, 8.0, ps, 5.0, 16).unwrap();
            let mut out = vec![0f32; n];
            st.read_band_f(pm[1], 0, &mut out[..(128 * w) as usize], 128).unwrap();
            st.read_band_f(pm[1], 128, &mut out[(128 * w) as usize..], h - 128).unwrap();
            drop(st);
            let _ = std::fs::remove_dir_all(&dir);
            out[(100 * w + 100) as usize]
        };
        // v67.4.14: 比值按"剔除尖峰帧后的 σ" (frames=16) 计算。
        // 总σ=0.03: 去掉尖峰后 σ≈0.026, 比值 2.5 < 5 → 挡掉 (保持天空值)
        assert!((run(0.03, "noisy") - 0.005).abs() < 1e-6, "高噪声像素的小幅尖峰应被挡");
        // 总σ=0.018 (几乎全部来自尖峰本身): 去掉后 σ≈0.007, 比值 9.7 → 注入。
        // 旧口径 (含尖峰帧) 比值只有 3.6, 会把真流星挡掉。
        assert!(run(0.018, "spike") > 0.06, "单帧尖峰应保留");
    }
}



#[cfg(test)]
mod weak_meteor_geometry_tests {
    use super::{principal_axis_aspect, WEAK_MIN_ASPECT};

    fn aspect_for_points(points: &[(f64, f64)]) -> f64 {
        let n = points.len() as f64;
        let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
        let my = points.iter().map(|p| p.1).sum::<f64>() / n;
        let cxx = points.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>() / n;
        let cyy = points.iter().map(|p| (p.1 - my).powi(2)).sum::<f64>() / n;
        let cxy = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / n;
        principal_axis_aspect(cxx, cyy, cxy)
    }

    #[test]
    fn elongated_trails_pass_in_horizontal_and_diagonal_directions() {
        let mut horizontal = Vec::new();
        let mut diagonal = Vec::new();
        for t in 0..80 {
            for q in -1..=1 {
                horizontal.push((t as f64, q as f64));
                diagonal.push((t as f64 + q as f64 * 0.7, t as f64 - q as f64 * 0.7));
            }
        }
        assert!(aspect_for_points(&horizontal) >= WEAK_MIN_ASPECT);
        assert!(aspect_for_points(&diagonal) >= WEAK_MIN_ASPECT);
    }

    #[test]
    fn compact_noise_blob_fails_elongation_gate() {
        let mut blob = Vec::new();
        for y in 0..9 {
            for x in 0..9 {
                blob.push((x as f64, y as f64));
            }
        }
        assert!(aspect_for_points(&blob) < WEAK_MIN_ASPECT);
    }
}

#[cfg(test)]
mod v37_chroma_memory_tests {
    use super::chroma_blur_worker_limit;

    #[test]
    fn chroma_blur_workers_are_capped() {
        assert_eq!(chroma_blur_worker_limit(12, 1_000_000, 0), 4);
        assert_eq!(chroma_blur_worker_limit(1, 1_000_000, 8192), 1);
    }

    #[test]
    fn chroma_blur_large_strips_reduce_workers() {
        let small = chroma_blur_worker_limit(4, 256 * 4096, 640);
        let large = chroma_blur_worker_limit(4, 1024 * 8192, 640);
        assert!(large <= small);
        assert!(large >= 1);
    }
}


#[cfg(test)]
mod v37_dilate_disk_memory_tests {
    use super::dilate_disk;

    fn reference(src: &[f32], w: i32, h: i32, r: i32) -> Vec<f32> {
        let (w, h) = (w as usize, h as usize);
        let mut halves: Vec<i32> = Vec::new();
        for dy in -r..=r {
            let half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
            if !halves.contains(&half) { halves.push(half); }
        }
        let mut hmax: Vec<Vec<f32>> = Vec::new();
        for &half in &halves {
            let mut hm = vec![0f32; w * h];
            for y in 0..h {
                for x in 0..w {
                    let mut m = 0f32;
                    let x0 = (x as i32 - half).max(0) as usize;
                    let x1 = (x as i32 + half).min(w as i32 - 1) as usize;
                    for xx in x0..=x1 {
                        if src[y * w + xx] > m { m = src[y * w + xx]; }
                    }
                    hm[y * w + x] = m;
                }
            }
            hmax.push(hm);
        }
        let mut out = vec![0f32; w * h];
        for dy in -r..=r {
            let half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
            let hm = &hmax[halves.iter().position(|&v| v == half).unwrap()];
            for y in 0..h {
                let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                for x in 0..w {
                    if hm[sy * w + x] > out[y * w + x] {
                        out[y * w + x] = hm[sy * w + x];
                    }
                }
            }
        }
        out
    }

    #[test]
    fn reused_workspace_is_bit_identical_to_original_disk_dilation() {
        let (w, h) = (37i32, 29i32);
        let src: Vec<f32> = (0..(w * h) as usize)
            .map(|i| (((i * 7919 + 17) % 997) as f32) / 997.0)
            .collect();
        for r in [1, 2, 6, 12, 14] {
            assert_eq!(dilate_disk(&src, w, h, r), reference(&src, w, h, r), "radius {r}");
        }
    }

    #[test]
    fn reused_workspace_preserves_edge_peak_and_zero_field() {
        let (w, h) = (11i32, 9i32);
        let mut src = vec![0.0f32; (w * h) as usize];
        src[0] = 1.0;
        src[(h as usize - 1) * w as usize + w as usize - 1] = 0.75;
        for r in [1, 4, 8] {
            assert_eq!(dilate_disk(&src, w, h, r), reference(&src, w, h, r));
        }
        assert!(dilate_disk(&vec![0.0; (w * h) as usize], w, h, 5).iter().all(|&v| v == 0.0));
    }
}

#[cfg(test)]
mod mw_micro_bench {
    use super::*;
    #[test]
    #[ignore]
    fn bench_mw_kernels() {
        let (w, h) = (3072i32, 704i32);
        let src: Vec<f32> = (0..(w * h) as usize).map(|i| if i % 997 == 0 { 1.0 } else { 0.0 }).collect();
        let t = std::time::Instant::now();
        let _ = dilate_disk(&src, w, h, 12);
        eprintln!("BENCH dilate_disk r12: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let _ = dilate_disk(&src, w, h, 14);
        eprintln!("BENCH dilate_disk r14: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        for r in [10, 32, 96, 288] {
            let _ = box_blur(&src, w, h, r);
        }
        eprintln!("BENCH box_blur x4: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let _ = soft_strip(&vec![0u8; (w * h) as usize], w, h);
        eprintln!("BENCH soft_strip: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let _ = sector_median_ref(&src, w, h, 0, 288, 128, 112, 8);
        eprintln!("BENCH sector_median_ref: {:.3}s", t.elapsed().as_secs_f64());
    }
}

#[cfg(test)]
mod purple_tone_tests {
    use super::{adaptive_tone_ratios, defringe_pixel, TONE_RATIO_B, TONE_RATIO_R};
    #[test]
    fn tone_ratio_display_is_neutral_blue_grey() {
        // v68.29: 正常档线性目标经 mode1 gamma 后显示约 0.95/1.07
        // (饱和回补后约 0.94/1.09), 对齐 Sequator/Siril 中性区,
        // 不再 v68.27 的 B/G 约 1.15 偏蓝。
        let e = 0.95 / 2.2;
        let rg = TONE_RATIO_R.powf(e);
        let bg = TONE_RATIO_B.powf(e);
        assert!((0.90..=0.97).contains(&rg), "R/G display={}", rg);
        assert!((1.03..=1.10).contains(&bg), "B/G display={}", bg);
    }
    #[test]
    fn adaptive_ratios_dome_vs_normal_vs_blue() {
        // FarmDrill 原始背景 (红缺失绿穹): 满分光穹档, R 抬 B 不降
        let (r, b, dome) = adaptive_tone_ratios([0.013833, 0.019863, 0.021406]);
        assert!(dome > 0.99, "dome={}", dome);
        assert!((r - 0.95).abs() < 0.01 && (b - 1.34).abs() < 0.01, "{}/{}", r, b);
        // NGC7000 原始近中性 / M45 红偏: 正常档
        for bgv in [[0.063839, 0.062544, 0.063353], [0.004407, 0.002591, 0.002862]] {
            let (r, b, dome) = adaptive_tone_ratios(bgv);
            assert!(dome < 0.01, "dome={}", dome);
            assert!((r - 0.88).abs() < 0.01 && (b - 1.16).abs() < 0.01, "{}/{}", r, b);
        }
        // SmallTree 原始 0.84/1.06: 近正常档, 不被误判光穹
        let (_, b, dome) = adaptive_tone_ratios([0.009007, 0.010706, 0.011331]);
        assert!(dome < 0.05 && b < 1.18, "dome={} b={}", dome, b);
        // 蓝偏场景 (原始 B/G 高, 如手机 JPG): 不算绿穹, B 目标下调
        let (_, b, dome) = adaptive_tone_ratios([0.006, 0.010, 0.020]);
        assert!(dome < 0.01 && (b - 1.16).abs() < 0.01, "dome={} b={}", dome, b);
    }
    #[test]
    fn defringe_post_pixel() {
        let (r, b) = defringe_pixel(72.0, 33.0, 83.0);
        assert!(r - 33.0 < 10.0, "r={}", r);
        assert!(b - 33.0 < 10.0, "b={}", b);
        // 天空/辉光带不触发
        assert_eq!(defringe_pixel(66.0, 70.0, 74.0), (66.0, 74.0));
        assert_eq!(defringe_pixel(122.0, 116.0, 103.0), (122.0, 103.0));
    }
}

#[cfg(test)]
mod highlight_detail_tests {
    use super::*;

    #[test]
    fn highlight_desat_kills_magenta_shoulder_keeps_dark() {
        // M45 实测肩部品红像素 (232,154,186): 去饱和后 G 明显抬升、
        // 通道差收敛; 暗像素与强度 0 逐值不变。
        let o = highlight_desat_pixel([232.0, 154.0, 186.0], 1.0);
        assert!(o[1] > 190.0, "g={}", o[1]);
        assert!(o[0] - o[1] < 40.0, "r-g={}", o[0] - o[1]);
        // 削顶品红星核转近白, 不压暗成灰甜甜圈
        let core = highlight_desat_pixel([255.0, 0.0, 255.0], 1.0);
        assert!(core[1] > 220.0 && core[0] > 240.0, "{:?}", core);
        assert_eq!(highlight_desat_pixel([60.0, 66.0, 75.0], 1.0), [60.0, 66.0, 75.0]);
        // v68.34 翼部淡青像素 (139,147,165): 通道差收敛但不压平
        let wing = highlight_desat_pixel([139.0, 147.0, 165.0], 1.0);
        assert!(wing[2] - wing[0] < 22.0 && wing[2] > wing[0], "{:?}", wing);
        assert_eq!(highlight_desat_pixel([232.0, 154.0, 186.0], 0.0), [232.0, 154.0, 186.0]);
        // 白芯保持近白
        let w = highlight_desat_pixel([255.0, 250.0, 245.0], 1.0);
        assert!(w[0] > 245.0 && w[1] > 245.0 && w[2] > 240.0, "{:?}", w);
    }

    #[test]
    fn purple_desat_kills_halo_keeps_nebula_pink_and_dark() {
        // M45 肩部紫晕像素 (155,140,160): exc=15 在带内, 紫晕项
        // 把 min(R,B)-G 从 15 压到 <8; purple=0 与旧式逐值一致。
        let o = highlight_desat_pixel_purple([155.0, 140.0, 160.0], 1.0, 1.0);
        assert!(o[0].min(o[2]) - o[1] < 8.0, "{:?}", o);
        assert_eq!(
            highlight_desat_pixel_purple([155.0, 140.0, 160.0], 1.0, 0.0),
            highlight_desat_pixel([155.0, 140.0, 160.0], 1.0)
        );
        // 星云粉 exc=60 超出带外: 紫晕项退出, 与旧式一致 (不吃 Hα)
        assert_eq!(
            highlight_desat_pixel_purple([200.0, 120.0, 180.0], 1.0, 1.0),
            highlight_desat_pixel([200.0, 120.0, 180.0], 1.0)
        );
        // 暗像素不动
        assert_eq!(
            highlight_desat_pixel_purple([60.0, 55.0, 65.0], 1.0, 1.0),
            [60.0, 55.0, 65.0]
        );
    }

    #[test]
    fn purple_cap_caps_halo_exc_keeps_pink_dark_and_core() {
        // M45 残留紫晕中位像素 (166,144,158) exc=14: cap=8 后
        // exc 压到 ~8 (mx 门全开), R/B 不动。
        let o = purple_cap_pixel([166.0, 144.0, 158.0], 8.0);
        assert!((o[0].min(o[2]) - o[1] - 8.0).abs() < 0.01, "{:?}", o);
        assert_eq!([o[0], o[2]], [166.0, 158.0]);
        // 星云粉 exc=60 带外退出 (不吃 Hα); 暗像素/星核白区不动;
        // cap<=0 逐值不变 (回旧锚)。
        assert_eq!(purple_cap_pixel([200.0, 120.0, 180.0], 8.0), [200.0, 120.0, 180.0]);
        assert_eq!(purple_cap_pixel([60.0, 55.0, 65.0], 8.0), [60.0, 55.0, 65.0]);
        assert_eq!(purple_cap_pixel([250.0, 230.0, 248.0], 8.0), [250.0, 230.0, 248.0]);
        assert_eq!(purple_cap_pixel([166.0, 144.0, 158.0], 0.0), [166.0, 144.0, 158.0]);
        // exc 已在 cap 内不动
        assert_eq!(purple_cap_pixel([100.0, 95.0, 102.0], 8.0), [100.0, 95.0, 102.0]);
    }

    #[test]
    fn unsharp_lum_delta_caps_undershoot() {
        // 亮星邻域: lum 60 blur 160 amount 0.3 旧下冲 -30 (黑月牙),
        // 钳制后 -6; 正增量不钳。
        assert_eq!(unsharp_lum_delta(60.0, 160.0, 0.3, 6.0), -6.0);
        assert!((unsharp_lum_delta(200.0, 100.0, 0.3, 6.0) - 30.0).abs() < 1e-4);
        assert!((unsharp_lum_delta(90.0, 100.0, 0.3, 6.0) + 3.0).abs() < 1e-4);
    }
    #[test]
    fn ds_asinh_pivot_anchor_slope_and_rolloff() {
        // 背景锚 t=1 -> disp; 默认 B=21 (v68.42 M45 线定版) 时
        // +11% 星云抬升约 10.5 级 (旧幂枢轴约 4, B=14 约 7);
        // 高光软压缩单调且不爆 255; 黑点 t=0 为低值非负。
        assert_eq!(TONE_DS_ASINH_B, 21.0);
        assert!((ds_asinh_pivot(1.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) - 62.0).abs() < 1e-9);
        let neb = ds_asinh_pivot(1.11, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) - 62.0;
        assert!(neb > 9.0 && neb < 11.0, "neb={}", neb);
        assert!(ds_asinh_pivot(0.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) < 35.0);
        assert!(ds_asinh_pivot(100.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) < 230.0);
        assert!(ds_asinh_pivot(2.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) > ds_asinh_pivot(1.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S));
    }
    #[test]
    fn ds_bg_sub_k_adaptive_bright_vs_dark_sky() {
        // v68.37 标定点 + v68.38 B=20/k 钳 0.42: M42 亮天空
        // rel 0.00128 -> k 钳 0.42; 子集 rel 0.00712 -> k 约 0.38;
        // M45 暗天空 rel 0.080 -> k=0 (颗粒已达上限, 不扰动);
        // 无噪声估计 -> 0。
        if std::env::var("SF_DS_BG_SUB").is_err() {
            // v68.34 合并: B=21 (M45 线) + hp_cap 7.6/k 钳 0.55/
            // 悬崖平滑 (M42 线); k=1-200*rel/7.6。
            let k42 = ds_bg_sub_k(Some(0.00128));
            assert!((k42 - 0.55).abs() < 1e-9, "k42={}", k42);
            let k42sub = ds_bg_sub_k(Some(0.00712));
            assert!(k42sub > 0.50 && k42sub <= 0.55, "k42sub={}", k42sub);
            assert!((ds_bg_sub_k(Some(0.00987)) - 0.55).abs() < 1e-9);
            // 子集 rel 0.0192 不再悬崖归零: k 约 0.495。
            let ksub = ds_bg_sub_k(Some(0.0192));
            assert!(ksub > 0.45 && ksub < 0.55, "ksub={}", ksub);
            // 中间 rel 平滑收: rel 0.03 -> k_raw 0.211 -> 0.148。
            let kmid = ds_bg_sub_k(Some(0.03));
            assert!(kmid > 0.10 && kmid < 0.20, "kmid={}", kmid);
            assert_eq!(ds_bg_sub_k(Some(0.080)), 0.0);
            assert_eq!(ds_bg_sub_k(None), 0.0);
            assert_eq!(ds_bg_sub_k(Some(0.0)), 0.0);
        }
    }
    #[test]
    fn ds_dome_factor_and_flat_scale_gates() {
        // v68.44 + v68.34 合并重标定 (24-40): M45 合并 spread
        // 12.3 / M42 合并 22.2 必须零触发; NGC7000 43.2 满
        // 触发; corr 偏差 M45 0.11/M42 0.066/NGC 0.335。
        assert_eq!(ds_dome_factor(12.3), 0.0);
        assert_eq!(ds_dome_factor(22.2), 0.0);
        assert_eq!(ds_dome_factor(24.0), 0.0);
        assert_eq!(ds_dome_factor(40.0), 1.0);
        assert_eq!(ds_dome_factor(43.2), 1.0);
        let mid = ds_dome_factor(32.0);
        assert!(mid > 0.4 && mid < 0.6, "mid={}", mid);
        assert_eq!(ds_flat_scale(0.066), 0.5);
        assert_eq!(ds_flat_scale(0.11), 0.5);
        assert_eq!(ds_flat_scale(0.14), 0.5);
        assert!((ds_flat_scale(0.335) - 0.625).abs() < 1e-9);
        let fm = ds_flat_scale(0.22);
        assert!(fm > 0.55 && fm < 0.60, "fm={}", fm);
    }
    #[test]
    fn robust_plane_cells_rejects_nebula_bump_keeps_gradient() {
        // 真梯度: 左 0.9 -> 右 1.1 (ref=1), 中部两格星云 +25% 离群。
        let mut cell = [[0f64; 4]; 3];
        for gy in 0..3 {
            for gx in 0..4 {
                cell[gy][gx] = 0.9 + 0.2 * (gx as f64 / 3.0);
            }
        }
        cell[1][1] += 0.25;
        cell[1][2] += 0.25;
        let fit = robust_plane_cells(&cell, 1.0).expect("fit");
        // 星云格拟合值贴近梯度面 (~0.967/1.033), 不追 +25% 超额
        assert!((fit[1][1] - 0.967).abs() < 0.03, "fit11={}", fit[1][1]);
        assert!((fit[1][2] - 1.033).abs() < 0.03, "fit12={}", fit[1][2]);
        // 梯度两端保留
        assert!((fit[0][0] - 0.9).abs() < 0.03, "fit00={}", fit[0][0]);
        assert!((fit[2][3] - 1.1).abs() < 0.03, "fit23={}", fit[2][3]);
        // 纯平场: 拟合恒等
        let flat = [[0.05f64; 4]; 3];
        let fit = robust_plane_cells(&flat, 0.05).expect("fit flat");
        for gy in 0..3 {
            for gx in 0..4 {
                assert!((fit[gy][gx] - 0.05).abs() < 1e-9);
            }
        }
    }
    #[test]
    fn jpg_neut_only_extreme_blue() {
        // 镇安天空显示中位 (26,31,46): 触发, B 增益约 0.87
        let g = jpg_neut_gains([26.0, 31.0, 46.0], 0.6);
        assert!(g[0] > 1.0 && g[2] > 0.80 && g[2] < 0.92, "{:?}", g);
        // 正常夜空 (60,66,74) 不触发; strength 0 不触发
        assert_eq!(jpg_neut_gains([60.0, 66.0, 74.0], 0.6), [1.0; 3]);
        assert_eq!(jpg_neut_gains([26.0, 31.0, 46.0], 0.0), [1.0; 3]);
    }
    #[test]
    fn purity_mf_gate_prefers_psf_over_spike() {
        // 同峰高: σ=1.18 PSF 星 vs 单 px 尖峰, 背景带确定性伪噪声。
        let (w, h) = (128i32, 128i32);
        let mut lum = vec![0.004f32; (w * h) as usize];
        let mut seed = 12345u32;
        for v in lum.iter_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v += ((seed >> 16) as f32 / 65535.0 - 0.5) * 0.0016;
        }
        let amp = 0.004f32;
        for dy in -4..=4 {
            for dx in -4..=4 {
                let d2 = (dx * dx + dy * dy) as f32;
                lum[((32 + dy) * w + 32 + dx) as usize] += amp * (-d2 / (2.0 * 1.18 * 1.18)).exp();
            }
        }
        lum[(96 * w + 96) as usize] += amp;
        let gate = purity_mf_gate(&lum, w, h, 2.5, 4.0);
        let g_psf = gate[(32 * w + 32) as usize];
        let g_spike = gate[(96 * w + 96) as usize];
        assert!(g_psf > g_spike + 0.15, "psf={} spike={}", g_psf, g_spike);
        assert!(g_psf > 0.4, "psf={}", g_psf);
    }
}

#[cfg(test)]
mod phase1_edge_stride_tests {
    use super::edge_sample_stride;
    #[test]
    fn stride_keeps_legacy_until_cap_then_scales() {
        assert_eq!(edge_sample_stride(0), 3);
        assert_eq!(edge_sample_stride(200_000), 3);
        assert_eq!(edge_sample_stride(200_001), 6);
        assert_eq!(edge_sample_stride(1_000_000), 15);
        // 均匀样本量封顶约 20 万
        for cand in [200_001usize, 600_000, 5_000_000] {
            assert!(cand * 3 / edge_sample_stride(cand) <= 200_000);
        }
    }
}

#[cfg(test)]
mod hdr_tone_tests {
    use super::hdr_soft_cap;
    #[test]
    fn soft_cap_identity_below_240_and_monotonic_above() {
        assert_eq!(hdr_soft_cap(100.0), 100.0);
        assert_eq!(hdr_soft_cap(240.0), 240.0);
        let mut prev = 240.0;
        for y in [245.0, 255.0, 270.0, 300.0, 400.0] {
            let v = hdr_soft_cap(y);
            assert!(v > prev && v < 255.0, "y={} v={}", y, v);
            prev = v;
        }
        // 高光纹理层次: 255 与 270 原值差 15 级, 滚降后仍可分辨
        assert!(hdr_soft_cap(270.0) - hdr_soft_cap(255.0) > 2.0);
    }
}
