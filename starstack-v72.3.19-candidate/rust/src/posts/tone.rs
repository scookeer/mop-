//! 调性常量/tone_map16_k/encode/jpg_neut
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
pub(crate) fn adaptive_tone_ratios(bgv: [f64; 3]) -> (f64, f64, f64) {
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
    params::DsParams::from_env().tone_deepsky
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
pub(crate) const LC_G_RADIUS: i32 = 256;
/// 细节限幅 (显示单位): 正向 (亮带) 与负向 (暗角防压死) 不对称。
pub(crate) const LC_G_CAP_HI: f32 = 24.0; // v68.24 (旧 30, SF_LC_CAP_HI)
pub(crate) const LC_G_CAP_LO: f32 = 8.0; // v68.27: 负向改天空限定后放宽 2->8 (旧 SF_LC_CAP_LO=2 + SF_LC_NEG_FG=0)
/// 全局参照局部对比增益。
pub(crate) const LC_G_GAIN: f64 = 1.6; // v68.27: 1.0->1.6 补中段对比 (旧 SF_LC_GAIN=1)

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
    let pp = params::PostParams::from_env();
    let neut = pp.tone.jpg_neut.unwrap_or(0.6);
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
    if pp.misc.debug && gains != [1.0; 3] {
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
    let pp = params::PostParams::from_env();
    let plut_scale = if hdr_tone { HDR_PLUT_EXT } else { 1.0 };
    // drizzle 网格宽×倍数: tone 条带瞬时内存封顶 (线程<=2;
    // 产物与线程数无关, strip_par 逐字节等值)。
    let threads = if grid_scale() > 1.0 { threads.min(2) } else { threads };
    let mut bg = estimate_background_s(st, p_img, w, h)?;
    // v68.32 SPCC: 线性星色增益 (默认 1/1/1 零影响)。只在 mode1
    // 与色比增益同路 (天空限定, 前景不波及, v68.26 教训)。
    let spcc_gain = [
        pp.tone.spcc_gain_r.unwrap_or(1.0),
        1.0,
        pp.tone.spcc_gain_b.unwrap_or(1.0),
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
            // v68.29: 自适应目标 (见 adaptive_tone_ratios); SF_TONE_NEUT
            // 0..1 在 v68.27 目标与自适应目标间对数插值, =0 精确回旧。
            let (ad_r, ad_b, dome) = adaptive_tone_ratios(bg_raw.unwrap_or(bgv));
            let neut = pp.tone.neut.unwrap_or(1.0).clamp(0.0, 1.0);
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
            let mut ratio_r = pp.tone.ratio_r.unwrap_or_else(|| blend(TONE_RATIO_R_V27, ad_r));
            let mut ratio_b = pp.tone.ratio_b.unwrap_or_else(|| blend(TONE_RATIO_B_V27, ad_b));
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
                let comp = pp.tone.spcc_disp_comp.unwrap_or(0.5).clamp(0.0, 1.0);
                if comp > 0.0 {
                    ratio_r *= spcc_gain[0].powf(comp);
                    ratio_b *= spcc_gain[2].powf(comp);
                }
            }
            if pp.misc.debug {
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
    if mode == 1 && pp.ds.tone_deepsky {
        if let (Some(target_old), Some(bgv_raw)) = (ds_target_old, bg_raw) {
            let bg_lum_raw = 0.299 * bgv_raw[0] + 0.587 * bgv_raw[1] + 0.114 * bgv_raw[2];
            let rel = estimate_rel_noise_s(st, p_img, w, h, bg_lum_raw)?;
            let k = ds_bg_sub_k(rel);
            ds_k = k;
            if pp.misc.debug {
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
    let tone_sat = pp.tone.sat.unwrap_or(if pp.ds.tone_deepsky { TONE_DS_SAT } else { TONE_SAT });
    // v68.39 品红副作用: ds_bg_sub 扣除 k 背景后超额斜率放大
    // 1/(1-k), 星云色度同步放大, 再叠 tone_sat=1.18 饱和回补,
    // M42 core 品红 px 0->213 (Siril 0, 同像素 Siril G 占优)。
    // k>0 时饱和回补超出 1 的部分按 (1-SF_DS_TEX_SAT_K*k) 收敛
    // (默认系数 0.65, k=0.6 时 1.18->1.11); 显式 SF_TONE_SAT
    // 覆盖不收敛, SF_DS_TEX=0/SF_DS_TEX_SAT=0 回旧。
    let mut tone_sat = if ds_k > 0.0
        && pp.ds.tex_part(params::DsTexPart::Sat)
        && pp.tone.sat.is_none()
    {
        let coeff = pp.ds.tex_sat_k.unwrap_or(1.0).clamp(0.0, 1.5); // v68.39 消融 sat100: 1.18->1.0 品红 45->1px lap 不变
        1.0 + (tone_sat - 1.0) * (1.0 - coeff * ds_k).max(0.0)
    } else {
        tone_sat
    };
    if pp.misc.debug {
        eprintln!("[ds-tex] ds_k={:.3} tone_sat={:.4} ds_tex={}", ds_k, tone_sat, ds_tex());
    }
    let tone_sat_fg = pp.tone.sat_fg;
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
        let disp_both = pp.tone.disp;
        let disp = disp_both.unwrap_or(if pp.ds.tone_deepsky { TONE_DS_DISP } else { TONE_BG_DISP });
        let disp_fg = pp.tone.disp_fg.unwrap_or_else(|| disp_both.unwrap_or(TONE_BG_DISP_FG));
        let bp_both = pp.tone.bp;
        let bp_sky = pp.tone.bp_sky.unwrap_or_else(|| bp_both.unwrap_or(if pp.ds.tone_deepsky { TONE_DS_BP_SKY } else { TONE_BP_SKY_FRAC }));
        let bp_fg = pp.tone.bp_fg.unwrap_or_else(|| bp_both.unwrap_or(TONE_BP_FG_FRAC));
        let pe = exponent * pp.tone.pe.unwrap_or(if pp.ds.tone_deepsky { TONE_DS_PE } else { TONE_PIVOT_EMUL });
        // 前景曲线指数独立 (默认 1.0 = v68.26): 天空陡化治灰不连带
        // 压暗地面。SF_TONE_PE_FG 可覆盖。
        let pe_fg = exponent * pp.tone.pe_fg.unwrap_or(TONE_PIVOT_EMUL_FG);
        // v68.34: 深空档天空曲线走 asinh (见 TONE_DS_ASINH_B);
        // 前景曲线与非深空档保持幂枢轴逐字节不变。
        let ds_b = if pp.ds.tone_deepsky {
            // v68.46: 亮天空 B 21->23 (M42 纹理斜率; 穹顶增量亮天空
            // 同步 4g->2g, NGC 总 B 仍 25 不变)
            params::ds_asinh_b_eff(pp.ds.asinh_b, ds_bright())
        } else {
            0.0
        };
        let ds_s = pp.ds.asinh_s.unwrap_or(TONE_DS_ASINH_S);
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
    if let Some(dir) = &pp.tone.dump_dir {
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
            if mode == 1 && pp.ds.tone_deepsky {
                let p10 = cells[(cells.len() as f64 * 0.10) as usize];
                let p90 = cells[((cells.len() as f64 * 0.90) as usize).min(cells.len() - 1)];
                let spread = p90 - p10;
                let explicit = pp.tone.lc_gain.is_some()
                    || pp.ds.asinh_b.is_some()
                    || pp.ds.bg_sub.is_some()
                    || pp.ds.dome_off;
                // SF_DS_DOME_G=<0..1> 强制穹顶因子 (消融: 显式 B/k/LC 时保持穹顶再平衡)
                let g = match pp.ds.dome_g {
                    Some(gv) => gv.clamp(0.0, 1.0),
                    None => if explicit { 0.0 } else { ds_dome_factor(spread) },
                };
                set_ds_dome_g(g);
                if pp.misc.debug {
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
                            let sat_base = pp
                                .tone
                                .sat
                                .unwrap_or(if pp.ds.tone_deepsky { TONE_DS_SAT } else { TONE_SAT });
                            tone_sat = if pp.ds.tex_part(params::DsTexPart::Sat)
                                && pp.tone.sat.is_none()
                            {
                                let coeff = pp.ds.tex_sat_k.unwrap_or(1.0).clamp(0.0, 1.5);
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
                            if pp.misc.debug {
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

