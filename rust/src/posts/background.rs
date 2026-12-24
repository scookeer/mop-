//! 背景估计/深空门/边缘色度修复/背景层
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
/// k_raw<0.30 按 k_raw^2/0.30 平滑收 (v68.41, 无悬崖跳变;
/// 暗天空组 M45 rel 0.080 -> k_raw<0 -> k=0 不扰动)。
/// SF_DS_BG_SUB=<k> 强制指定 (0=关, 逐字节回旧口径);
/// SF_DS_BG_HP_CAP 覆盖颗粒预算。
pub fn ds_bg_sub_k(rel_noise: Option<f64>) -> f64 {
    let dsp = params::DsParams::from_env();
    if let Some(k) = dsp.bg_sub {
        return k.clamp(0.0, 0.90);
    }
    let rel = match rel_noise {
        Some(r) if r.is_finite() && r > 0.0 => r,
        _ => return 0.0,
    };
    let hp_cap = dsp.bg_hp_cap.unwrap_or(7.6).max(0.1);
    // B 单一基数默认 21 (v70 统一, params::ds_asinh_b_eff;
    // tone 亮天空 +2 为标定偏移, 本读点不加)。
    let b = params::ds_asinh_b_eff(dsp.asinh_b, false);
    let s = dsp.asinh_s.unwrap_or(TONE_DS_ASINH_S).max(1e-6);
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
    params::DsParams::from_env().tex_enabled()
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
pub(crate) fn set_ds_dome_g(g: f64) {
    DS_DOME_G_MILLI.store((g.clamp(0.0, 1.0) * 1000.0) as u32, std::sync::atomic::Ordering::Relaxed);
}
pub fn ds_bright() -> bool {
    if !ds_tex() {
        return false;
    }
    match params::DsParams::from_env().bright_override {
        Some(v) => v,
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
pub(crate) fn edge_sample_stride(candidates_at_stride3: usize) -> usize {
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
    if params::MiscParams::from_env().edge_repair_off {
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
    if params::MiscParams::from_env().debug {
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

