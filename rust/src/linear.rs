//! 线性管线 (LinearStacker + SeqEngine 线性入口) 的 Rust 移植。
//! 流程/阈值/摘要文案逐式对照 Java v2.0.2; 平面用 FP32 文件 backing。
//! v3.0 新增: 融合阶段削顶重建 (修复 #1, posts::reconstruct_clip_s)、
//! 堆栈后孤立尖峰清理 (修复 #2, posts::clean_spikes_s)、银河强档新
//! 增益 (修复 #3, posts::MW_GAINS_STRONG)。

use crate::aligner::{accept_transform, transform_reject_reason, align_refined, align_with_init, warp_band_sub_f, warp_band_sub_f_kernel, PtMap, ResampleKernel, Transform};
use crate::quality::{self, FrameQuality, QOptions};
use crate::detector::{Star, DEFAULT_THRESHOLD_COEFF};
use crate::dng;
use crate::post::{clamp255, gauss_blur_sep};
use crate::posts;
use crate::satellite;
use crate::skymask::{self, Model};
use crate::store::{BandStore, F32, U16, U8, U32};
use std::collections::HashSet;
use std::path::PathBuf;

mod sources;
pub use self::sources::*;
mod proxy;
pub use self::proxy::*;
mod align;
pub use self::align::*;
mod accum;
mod drizzle;
use self::drizzle::{accumulate_pass_a_drizzle, apply_sigma_clip_pass_b_drizzle, jitter_stats, DrizzleCfg};
mod partial_hdr;
pub use self::partial_hdr::{PARTIAL_AVG, PARTIAL_FREEZE, PARTIAL_MEDIAN};
use self::partial_hdr::*;
pub(crate) use self::accum::*;
mod masks;
pub use self::masks::*;
mod motion_mask;
pub use self::motion_mask::*;
mod validity;
pub use self::validity::*;
mod summary;
use self::summary::*;
mod trail_edit;
pub use self::trail_edit::*;
mod startrails;
pub use self::startrails::*;
#[cfg(test)]
mod tests;

pub type LRes<T> = Result<T, String>;
pub type Prog<'a> = dyn FnMut(i32, i32, &str) + 'a;

pub const MODE_LANDSCAPE: i32 = 0;
pub const MODE_SKY: i32 = 1;
pub const MODE_TRAILS: i32 = 2;
/// Dedicated meteor workflow ID; uses sky alignment but always enables meteor fusion.
pub const MODE_METEOR: i32 = 3;
pub const ENHANCE_OFF: i32 = 0;
pub const ENHANCE_NATURAL: i32 = 1;
pub const ENHANCE_STRONG: i32 = 2;
pub const MW_OFF: i32 = 0;
pub const MW_STANDARD: i32 = 1;
pub const MW_STRONG: i32 = 2;

#[derive(Clone)]
pub struct LinOptions {
    pub mode: i32,
    pub ground_denoise: bool,
    pub remove_gradient: bool,
    pub meteor: bool,
    pub purity: bool,
    pub enhance_mode: i32,
    pub mw_enhance: i32,
    pub sky_flatten: bool,
    pub export_float: bool,
    /// 32 位浮点线性快照 (spec export_fits32=1): 额外产出 lin32 三平面
    /// 供 FITS32 导出, 绕开 lin16 量化/钳顶。默认关, 零影响。
    pub export_fits32: bool,
    /// 深空档 (spec tone_deepsky=1 / SF_TONE_DEEPSKY=1): 调性走深空
    /// 参数 (posts::tone_deepsky) 且背景拉平只做 4×3 粗网格、跳过
    /// 256px 天光减除 —— 后者把 ~千 px 弱星云当背景扣掉大半
    /// (M45 实测星云 SNR/px 0.64→关拉平 1.74)。SF_DEEPSKY_GLOW=1
    /// 可在深空档内恢复天光减除。默认关, 既有口径逐字节不变。
    pub deepsky: bool,
    /// v68.32 SPCC 星色校准 (opt-in, spec spcc=1+星表包+hint):
    /// 调性前在线性栈上解算+测光回归, 增益经 SF_SPCC_GAIN_* 进
    /// 调性链 (天空限定)。None=关, 既有口径逐字节不变。失败回退
    /// 近似星色并在 LinResult.spcc_label 标注, 不冒充 SPCC。
    pub spcc: Option<crate::spcc::SpccCfg>,
    /// spec spcc=1 但缺星表包/hint 时的原因 (job 层填): 摘要必须
    /// 明示未校准, 不得静默当未开启 (假接线)。None=未请求/齐全。
    pub spcc_unavailable: Option<String>,
    /// 用户已请求 SPCC (spec spcc_requested=1 或 spcc=1): summary/
    /// diag 必须记录 requested/effective/原因, 不静默。
    pub spcc_requested: bool,
    /// 未启用原因码: missing_hint/invalid_hint/catalog_unavailable/
    /// solve_failed/rendered_input (空=已解算或未请求)。
    pub spcc_unavailable_reason: String,
    pub horizon_offset_frac: f32,
    /// 手动涂抹的天空/地景覆盖层 (仅星野模式)。
    pub mask_paint: Option<std::sync::Arc<crate::skymask::MaskPaint>>,
    /// R58: 可选的端侧 AI 语义分割天空概率图 (float32 0..1, 宽, 高, 融合权重)。
    pub semantic_mask: Option<(std::sync::Arc<Vec<f32>>, i32, i32, f32)>,
    pub display_names: Vec<String>,
    pub temp_dir: PathBuf,
    pub hot_filter: bool,
    /// 修复 #1 开关 (默认开; 关时与 v2.0.2 融合行为一致, 供 A/B 实测)。
    pub clip_reconstruct: bool,
    pub corr_grid: bool,
    /// v36.22 实验: 星点圆化 (沿天空漂移方向反卷积曝光拖尾), 默认关。
    /// 星轨渐隐尾迹 (仅星轨模式): 0 关; 1/2/3 = 尾长约 总帧数的 1/2 / 1/4 / 1/8。
    pub trail_fade: i32,
    /// 星轨生长视频数据 (逐像素增长帧号 + 首帧底图); 默认关不改变成图。
    pub trail_growth: bool,
    /// R34 星轨缺口填补 (仅星轨模式): 0 关; 1/2/3 = 轻度/中度/强力桥接短时断轨。
    pub trail_gap_fill: i32,
    /// R34 Pass-B 单通道色度离群保护 (默认开): 防止纯色热噪点或彩色频闪灯绕过亮度级 σ 裁剪。
    pub clip_chroma_guard: bool,
    /// 快速模式: 跳过 σ 截断第二遍 (自检由 job 层关闭)
    pub fast: bool,
    /// 手动排除区 (归一化): (x/宽, y/高, 半径/宽); 盘内不做流星融合注入。
    pub exclude_norm: Vec<(f32, f32, f32)>,
    /// 预览图宽高比 (界面取点时的 宽/高); 与引擎图宽高比相差超过 3% 视为方向不一致, 排除区被忽略。0 = 不检查。
    pub exclude_aspect: f32,
    /// 修复 #2 开关 (默认开)。
    pub spike_clean: bool,
    /// v3.7 (默认开): 主档流星融合不处理已检测星点附近的像素 (星点否决圆盘)。
    pub meteor_star_veto: bool,
    /// v3.8 (默认开): 主档融合对"纯天空"像素加严阈值 (≥8σ 的绝对超出量)。
    pub meteor_sky_strict: bool,
    /// 默认开: 流星融合只保留检出的轨迹 (长直线 / 细长连通块), 其余注入撤销。
    pub meteor_trails_only: bool,
    /// 流星加强档位 (spec meteor_enhance / env SF_METEOR_ENHANCE):
    /// 0 关 (默认, 逐字节不变) / 1 仅弱档 / 2 全档。只作用可信
    /// 轨迹 (见 satellite::plan_enhance), 静态图与视频补丁共用。
    pub meteor_enhance: i32,
    /// 对齐残差过大、不参与流星融合的帧序 (由引擎在累积前填写)。
    pub meteor_skip: Vec<i32>,
    /// v3.9 (默认开): 星点位置用高斯加权迭代质心精修 (对齐精度)。
    pub refine_centroid: bool,
    /// 修复 #5 开关 (v3.1.1, 默认开): 固定图样否决——融合 max 注入时
    /// 否决源像素落在传感器固定图样 (热像素/地面固定光源) 位置的采样。
    /// v3.1.4 背景色度治理总开关 (默认开): 堆栈域多尺度色度收缩
    /// (chroma_stack, 默认开) + 逐帧低频色度归一化 (chroma_frame,
    /// 默认关 — §25 实测: 开启时色斑硬门不过且流星头融合对校正
    /// 场敏感, 仅经 spec chroma_frame=1 / SF_CHROMA_FRAME=1 启用)。
    pub chroma_manage: bool,
    pub chroma_stack: bool,
    pub chroma_frame: bool,
    /// 修复 #3: 强档增益覆盖 (默认 posts::MW_GAINS_STRONG)。
    pub mw_strong_gains: [f32; 4],
    /// v3.1.5 逐帧并行: worker 数 (0 = 自动)。强制单线程:
    /// spec threads=1 或环境变量 SF_THREADS=1 (见 par_threads)。
    pub threads: i32,
    /// v3.1.6 线四: 解码+检测段专用 worker 数 (0 = 跟随 threads)。
    /// 自动口径下该段上限 6 (其余段 4): 解码是 v3.1.5 后最大单
    /// 段 (真机 132.7s), 且其 worker 内存画像 (整帧解码 ~52MB)
    /// 与累积段不同, 分开封顶。见 par_threads_decode。
    pub threads_decode: i32,
    /// v3.1.6 线三: 应用内自检开关 (spec selfcheck=0 或环境变量
    /// SF_NO_SELFCHECK 关闭)。自检只读度量, 不影响任何产物。
    pub selfcheck: bool,
    /// 重采样核 (图像本体 warp; 门控/有效性标志平面恒双线性):
    /// Bilinear = 基线逐字节; Cubic = Catmull-Rom 双三次;
    /// Lanczos3 = 6 抽头窗 sinc。后两者同带中心 2x2 min/max
    /// 抗振铃钳位。默认 Bilinear; 分模式默认策略在 job 层
    /// (深空档 Cubic), spec interp_kernel=bilinear/cubic/lanczos3
    /// 或旧键 interp_cubic=0/1, env SF_INTERP_KERNEL 覆盖。
    pub interp_kernel: ResampleKernel,
    /// 请求来源明示: default/spec:<值>/env:<值>/spec:interp_cubic=<0|1>。
    pub interp_kernel_requested: String,
    /// 无效请求等需进 summary 的明示 (空 = 无)。
    pub interp_kernel_note: String,
    /// 彩噪: 色度金字塔收缩档位 (0 = 标准/现行, 1..3 渐强; spec chroma_nr)。
    pub chroma_nr: i32,
    /// 帧质量 (见 quality.rs): 自动剔除云遮/失焦/抖动帧 (spec q_reject=1)。
    pub quality_reject: bool,
    /// 帧质量: 按锐度×星点覆盖对帧加权 (spec q_weight=1)。
    pub quality_weight: bool,
    /// 筛片评分 (spec screen, 默认开只明示; screen_apply=1 才降权/排除)。
    pub screen: bool,
    pub screen_apply: bool,
    pub screen_downweight_score: f32,
    pub screen_exclude_score: f32,
    pub screen_protect: Vec<i32>,
    pub screen_exclude: Vec<i32>,
    pub screen_undo: Vec<i32>,
    /// 筛片 history 基线分 (spec screen_history_score, 默认 0=无历史
    /// 基线不启用 history 臂; >0 时 screen_dual 双线判定)。旧版
    /// screen_dual 无入口不可达, spec 写了也被静默忽略。
    pub screen_history_score: f32,
    /// history 原始请求是否非法 (spec 值非数字/非有限/负数): 明示
    /// invalid_history_score, 不静默当 0。
    pub screen_history_invalid: bool,
    /// 逐帧天空背景归一化: 加性对齐到参考帧 (spec norm_bg=1)。
    pub normalize_bg: bool,
    /// 基于未饱和星点积分亮度的混合曝光匹配。
    pub exposure_match: bool,
    /// Optional durable checkpoint directory supplied by the Android task identity bridge.
    pub checkpoint_dir: Option<PathBuf>,
    /// 累积阶段两次存盘的最小间隔 (秒)。
    pub checkpoint_interval_secs: u64,
    /// 去光污染强度 0 轻 / 1 标准 / 2 强 (纯天空、流星模式)。
    pub gradient_level: i32,
    /// 背景梯度提取 (spec bg_extract=1 / env SF_BG_EXTRACT): 多项式+RBF
    /// 稳健拟合扣残差梯度, 保星云。默认关, 关时逐字节不变。
    pub bg_extract: bool,
    /// 降噪强度 0 轻 / 1 标准 / 2 强 (强档不保护暗星)。
    pub denoise_level: i32,
    /// Stable fingerprint combining request parameters and source-content manifest.
    pub checkpoint_fingerprint: String,
    /// job 层已按解码缓存门槛预留的可用空间 (cache_need_bytes:
    /// 缓存本体 + BandStore 估算 + 256MiB)。检查点空间判定在此
    /// 之外另算约 100 B/px; 0 = 无解码缓存帧组 (argb/f16/混合),
    /// 判定基线退化为 BandStore 估算 + 预留。
    pub space_reserved_bytes: i64,
    /// 部分冻结模式: 0 平均 (默认, 现行行为) / 1 冻参考 / 2 中值。
    /// 选区来自 partial_mask (涂抹网格) 或 partial_rect (归一化矩形);
    /// 模式 >0 但无选区时不生效 (摘要明示)。见 linear/partial_hdr.rs。
    pub partial_mode: i32,
    pub partial_mask: Option<std::sync::Arc<crate::skymask::MaskPaint>>,
    pub partial_rect: Option<[f32; 4]>,
    /// HDR 包围曝光合成 (默认关): 强制曝光匹配 + 饱和感知权重。
    pub hdr_bracket: bool,
    /// 逐帧 EXIF 有效曝光 EV (job 层读文件头/spec 注入; 空/None=无)。
    pub frame_ev: Vec<Option<f64>>,
    /// 彗星对齐逐帧预平移 (参考系坐标, px, 按帧序): 第 i 帧累积时
    /// 输出坐标先平移 frame_offsets[i] 再走星空对齐变换, 即把每帧
    /// 的彗核拉回参考历元位置。空 = 关 (默认, 既有路径逐字节不变)。
    /// spec: frame_offsets=dx,dy;dx,dy;... (job 层解析)。
    pub frame_offsets: Vec<(f32, f32)>,
    /// 深空 drizzle 倍数 (spec drizzle_scale): 0/1 = 关 (默认, 既有
    /// 路径逐字节不变); 1.5/2.0 = 积累端 drop 重叠核输出放大网格。
    /// 仅纯天空模式 (mode=1); 与部分冻结/HDR 组合明确报错, 检查点
    /// 自动关闭并在摘要明示。见 linear/drizzle.rs。
    pub drizzle_scale: f32,
    /// drizzle drop 边长 (源 px, spec drizzle_pixfrac, 默认 0.8;
    /// 钳 0.3..1.0)。越小越锐、权重图涨落越大。
    pub drizzle_pixfrac: f32,
    /// 缩星候选档 R5+中心窗+f0.60 (spec star_shrink_nox=1, 默认关):
    /// noX starless 显示域图外部提供, 引擎做门控自适应 gamma
    /// + 重合成。关时逐字节不变; 开但 starless 缺失时
    /// effective=0 + reason 明示。翼收益不保留 (见 posts::starshrink)。
    pub star_shrink_nox: bool,
    /// S1 超峰实验档 (spec star_shrink_s1exceed=1, 默认关):
    /// 峰值钳制核+环带返还, 依赖外部 starless 文件;
    /// ORT 砍除后 App 无来源, 开而无文件 eff0 no_model_pack。
    pub star_shrink_s1exceed: bool,
    /// S1 starless provider 串 (App 下发, 白名单透传 diag)。
    pub s1exceed_provider: String,
    /// starless argb 原始文件路径 (LE i32, 与成品同尺寸)。
    pub star_shrink_starless_file: Option<String>,
    /// 可选包/推理提供方 diag 透传 (App 侧 NoxPack 状态):
    /// provider_reason 白名单 no_model_pack/model_pack_unreadable/
    /// model_pack_incompatible/inference_failed; 无 starless 且
    /// 本字段非空时 reason 用它替代 no_starless 明示。
    pub star_shrink_provider_reason: String,
    pub star_shrink_pack_version: String,
    pub star_shrink_model_sha256: String,
    pub star_shrink_tiles: i64,
    pub star_shrink_infer_wall_ms: i64,
    /// AI 降噪候选 (spec ai_denoise=1, 默认关, 与缩星独立):
    /// mi li 4 通道模型材料缺失, provider 未落地; 开但无
    /// denoised starless 文件/sigma 原值时 effective=0 明示,
    /// 禁静默替代。双开 A 序见 posts::starshrink::ai_chain_argb。
    pub ai_denoise: bool,
    pub ai_denoise_denoised_file: Option<String>,
    /// sigma 原值 (provider 下发; <=0 = 缺失, 不猜测)。
    pub ai_denoise_sigma: f32,
    pub ai_denoise_sigma_raw: f32,
    pub ai_denoise_sigma_cap_hit: bool,
    pub ai_denoise_provider_reason: String,
    /// 聚合域声明: global_scalar 主臂 / per_channel 仅敏感性。
    pub ai_denoise_aggregation: String,
}

impl Default for LinOptions {
    fn default() -> Self {
        LinOptions {
            mode: MODE_LANDSCAPE,
            ground_denoise: true, // v68.33 默认开: 地面时序截尾均值 (见 partial_hdr::ground_temporal_planes)
            remove_gradient: true,
            meteor: true,
            purity: true,
            enhance_mode: ENHANCE_NATURAL,
            mw_enhance: MW_STANDARD,
            sky_flatten: true,
            export_float: false,
            export_fits32: false,
            deepsky: false,
            spcc: None,
            spcc_unavailable: None,
            spcc_requested: false,
            spcc_unavailable_reason: String::new(),
            horizon_offset_frac: 0.0,
            mask_paint: None,
            semantic_mask: None,
            display_names: Vec::new(),
            temp_dir: std::env::temp_dir(),
            hot_filter: true,
            clip_reconstruct: true,
            // 修复#4 验收未达标 (合成畸变大旋转组: 三阶多项式已把最差
            // 角 RMS 压到 0.264px 的质心噪声地板, 局部校正改善 +0.0%),
            // 按"有证据才合入"原则默认关闭; 代码与门控保留备查。
            corr_grid: false,
            trail_fade: 0,
            trail_growth: false,
            trail_gap_fill: 0,
            clip_chroma_guard: true,
            fast: false,
            exclude_norm: Vec::new(),
            exclude_aspect: 0.0,
            spike_clean: true,
            meteor_star_veto: true,
            meteor_sky_strict: true,
            meteor_trails_only: true,
            meteor_enhance: 0,
            meteor_skip: Vec::new(),
            refine_centroid: true,
            // v67.4.16: 只保留轨迹后固定热像素不会再成链注入, 否决反而
            // 在流星上打出黑点, 默认关。
            chroma_manage: true,
            chroma_stack: true,
            chroma_frame: false,
            mw_strong_gains: posts::MW_GAINS_STRONG,
            threads: 0,
            threads_decode: 0,
            selfcheck: true,
            interp_kernel: ResampleKernel::Bilinear,
            interp_kernel_requested: "default".to_string(),
            interp_kernel_note: String::new(),
            chroma_nr: 0,
            quality_reject: false,
            quality_weight: false,
            screen: true,
            screen_apply: false,
            screen_downweight_score: 0.0,
            screen_exclude_score: 0.0,
            screen_protect: Vec::new(),
            screen_exclude: Vec::new(),
            screen_undo: Vec::new(),
            screen_history_score: 0.0,
            screen_history_invalid: false,
            normalize_bg: true,
            exposure_match: false,
            checkpoint_dir: None,
            checkpoint_interval_secs: 60,
            gradient_level: 1,
            bg_extract: false,
            denoise_level: 0, // v68.24: 默认轻档保细节 (旧默认 1)
            checkpoint_fingerprint: String::new(),
            space_reserved_bytes: 0,
            partial_mode: PARTIAL_AVG,
            partial_mask: None,
            partial_rect: None,
            hdr_bracket: false,
            frame_ev: Vec::new(),
            frame_offsets: Vec::new(),
            drizzle_scale: 0.0,
            drizzle_pixfrac: 0.8,
            star_shrink_nox: false,
            star_shrink_s1exceed: false,
            s1exceed_provider: String::new(),
            star_shrink_starless_file: None,
            star_shrink_provider_reason: String::new(),
            star_shrink_pack_version: String::new(),
            star_shrink_model_sha256: String::new(),
            star_shrink_tiles: 0,
            star_shrink_infer_wall_ms: 0,
            ai_denoise: false,
            ai_denoise_denoised_file: None,
            ai_denoise_sigma: 0.0,
            ai_denoise_sigma_raw: 0.0,
            ai_denoise_sigma_cap_hit: false,
            ai_denoise_provider_reason: String::new(),
            ai_denoise_aggregation: String::new(),
        }
    }
}

/// v3.1.5 并行 worker 数解析: 环境变量 SF_THREADS (≥1) 优先,
/// 其次 spec threads (>0), 否则自动 = min(可用并行度, 4)。
/// 1 = 强制单线程 (与多线程走同一代码路径, 产物逐字节一致为
/// 等值性硬门)。自动上限 4 是内存预算: 每 worker 在检测段持
/// 一帧完整解码 (~52MB), 累积段持区域解码 + 条带缓冲
/// (~45MB), MW 段持条带金字塔缓冲 (~70MB); 4 worker 的瞬时
/// 增量约 +290MB (主机实测 RSS 279MB→566MB @4 线程)。
pub fn par_threads(opt: &LinOptions) -> usize {
    if let Ok(v) = std::env::var("SF_THREADS") {
        if let Ok(n) = v.trim().parse::<i32>() {
            if n >= 1 {
                return (n as usize).min(16);
            }
        }
    }
    if opt.threads > 0 {
        return (opt.threads as usize).min(16);
    }
    let avail = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    avail.min(thread_cap(4, 8)).max(1)
}

/// 跨格式星集口径悬殊判定 (第二梯队残留归因): 混合组 (RAW 与非 RAW
/// 并存) 且对齐星表长度比 >3 时返回 Some(最小长度), 仅用于 summary
/// 注明与诊断 (Farm Drill 实测 RAW 180 vs 机内 JPG 2207); 不截断星表
/// (实测截断使全星表校验命中率崩塌, 见调用处注释)。纯格式组/星数
/// 接近时 None。最小长度 <20 时不判定。
pub fn cross_format_align_cap(raw_flags: &[bool], align_counts: &[usize]) -> Option<usize> {
    let mixed = raw_flags.iter().any(|&r| r) && raw_flags.iter().any(|&r| !r);
    if !mixed || align_counts.is_empty() {
        return None;
    }
    let amin = *align_counts.iter().min().unwrap();
    let amax = *align_counts.iter().max().unwrap();
    if amin >= 20 && amax > amin * 3 {
        Some(amin)
    } else {
        None
    }
}

/// 累积段按图像宽度限制 worker，避免每个 worker 的解码/warp/累加
/// 条带缓冲随宽度线性放大后，在高分辨率设备上叠加成过高峰值。
/// 预算只用于并发上限，不改变像素计算顺序或融合算法。
fn accum_worker_limit(requested: usize, width: i32, budget_bytes: u64) -> usize {
    let requested = requested.max(1);
    if width <= 0 {
        return 1;
    }
    // 约 12 KiB/列 + 32 MiB 固定开销，覆盖源条带、warp 结果、
    // RGB/权重/可选 purity 暂存及解码器工作区的保守估算。
    let per_worker = 32u64 * 1024 * 1024
        + (width as u64).saturating_mul(12 * 1024);
    let by_memory = (budget_bytes / per_worker).max(1) as usize;
    requested.min(by_memory).max(1)
}

fn par_threads_accum(opt: &LinOptions, width: i32) -> usize {
    let available = mem_avail_mb();
    // 最多将可用内存的 20% 分给累积段的并行工作集；上限 384 MiB。
    // 无法读取 MemAvailable 时采用 192 MiB 保守预算。
    let budget_mb = if available > 0 {
        ((available / 5).clamp(96, 640)) as u64
    } else {
        192
    };
    accum_worker_limit(par_threads(opt), width, budget_mb * 1024 * 1024)
}

/// Sigma 第二遍每个并行条带同时持有统计累加器、均值/σ平面、源帧
/// 与 warp 临时缓冲。按宽度限制 worker，避免显式线程数覆盖内存安全上限。
fn sigma_worker_limit(requested: usize, width: i32, budget_bytes: u64) -> usize {
    let requested = requested.max(1);
    if width <= 0 {
        return 1;
    }
    // 16 KiB/列覆盖 128 行条带中的多组 f32 缓冲和解码/warp 余量，
    // 再加 8 MiB 固定开销。属于保守估算，不等同于设备实测 RSS。
    let per_worker = 8u64 * 1024 * 1024
        + (width as u64).saturating_mul(16 * 1024);
    let by_memory = (budget_bytes / per_worker).max(1) as usize;
    requested.min(by_memory).max(1)
}

fn par_threads_sigma(opt: &LinOptions, width: i32) -> usize {
    let available = mem_avail_mb();
    // Sigma 第二遍的带缓冲更重，最多使用可用内存的 10%，预算上限 192 MiB。
    // 无法读取 MemAvailable 时使用 96 MiB；单 worker 始终保留。
    let budget_mb = if available > 0 {
        ((available / 8).clamp(48, 384)) as u64
    } else {
        96
    };
    sigma_worker_limit(par_threads(opt), width, budget_mb * 1024 * 1024)
}

/// 系统可用内存 (MB); 读不到返回 0。
fn mem_avail_mb() -> i64 {
    if let Ok(t) = std::fs::read_to_string("/proc/meminfo") {
        for l in t.lines() {
            if let Some(rest) = l.strip_prefix("MemAvailable:") {
                let kb: i64 = rest.trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
                return kb / 1024;
            }
        }
    }
    0
}

/// 线程上限: 默认 base; 可用内存 ≥3 GB 时放宽到 big (如 8 核机型)。
fn thread_cap(base: usize, big: usize) -> usize {
    if mem_avail_mb() >= 3000 {
        big
    } else {
        base
    }
}

/// v3.1.6 线四: 解码+检测段 worker 数。优先序: SF_THREADS_DECODE
/// > SF_THREADS (全局覆盖, 含 =1 强制全串行语义不变) > spec
/// threads_decode > spec threads > 自动 min(可用并行度, 6)。
/// 该段每 worker 持一帧完整解码 (~52MB) + 检测代理, 6 worker 的
/// 瞬时增量较 4 worker 约 +104MB (主机 RSS 对照见 REPORT §28);
/// 其余段维持 par_threads 的 4 上限 (累积/MW 的带缓冲更重)。
pub fn par_threads_decode(opt: &LinOptions) -> usize {
    for var in ["SF_THREADS_DECODE", "SF_THREADS"] {
        if let Ok(v) = std::env::var(var) {
            if let Ok(n) = v.trim().parse::<i32>() {
                if n >= 1 {
                    return (n as usize).min(16);
                }
            }
        }
    }
    if opt.threads_decode > 0 {
        return (opt.threads_decode as usize).min(16);
    }
    if opt.threads > 0 {
        return (opt.threads as usize).min(16);
    }
    let avail = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    avail.min(thread_cap(6, 8)).max(1)
}

/// v3.1.5: 并行段调度 — 以 AtomicUsize 领取工作项, 每 worker 用
/// 独立 fork 的帧源; 错误按工作项序号取最小者返回 (与串行首个
/// 错误语义一致)。job 返回该项的解码耗时, 调度器按 worker 汇
/// 总返回 (计时归因用: 并行取最大 worker 值 = 关键路径口径;
/// 单 worker 时即串行累计值, 与旧口径逐值相同)。段内解码内部
/// 线程预算置 1 (并发由 worker 数提供, 总解码线程 ≤ worker
/// 数, 有界; 单 worker 不动预算, 保持串行段原行为)。
/// 临时限制 DNG 解码器内部线程数。使用 RAII 恢复旧值，确保并行段
/// 正常返回、返回错误或 panic 展开时都不会把进程级解码预算永久留在 1。
struct DecodeCapGuard {
    previous: usize,
}

impl DecodeCapGuard {
    fn single_threaded() -> Self {
        let previous = crate::dng::DECODE_CAP.swap(1, std::sync::atomic::Ordering::Relaxed);
        Self { previous }
    }
}

impl Drop for DecodeCapGuard {
    fn drop(&mut self) {
        crate::dng::DECODE_CAP.store(self.previous, std::sync::atomic::Ordering::Relaxed);
    }
}

fn par_for_each_src(
    n_items: usize,
    threads: usize,
    src: &dyn LinearSource,
    job: &(dyn Fn(usize, &mut dyn LinearSource) -> LRes<f64> + Sync),
) -> LRes<Vec<f64>> {
    if n_items == 0 {
        return Ok(Vec::new());
    }
    let nw = threads.min(n_items).max(1);
    if nw == 1 {
        let mut s = src.fork().ok_or("帧源不支持 fork")?;
        let mut sum = 0.0;
        for i in 0..n_items {
            sum += job(i, &mut *s)?;
        }
        return Ok(vec![sum]);
    }
    // 解码内部并行度交给外层 worker 管理；guard 保证异常退出时恢复。
    let _decode_cap_guard = DecodeCapGuard::single_threaded();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let errs: std::sync::Mutex<Vec<(usize, String)>> = std::sync::Mutex::new(Vec::new());
    let sums: std::sync::Mutex<Vec<f64>> = std::sync::Mutex::new(Vec::new());
    let next_ref = &next;
    let errs_ref = &errs;
    let sums_ref = &sums;
    let src_ref = src;
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let cancelled_ref = &cancelled;
    std::thread::scope(|sc| {
        for _ in 0..nw {
            sc.spawn(move || {
                let mut s = match src_ref.fork() {
                    Some(s) => s,
                    None => {
                        errs_ref
                            .lock().unwrap_or_else(|e| e.into_inner())
                            .push((usize::MAX, "帧源不支持 fork".to_string()));
                        return;
                    }
                };
                let mut my = 0.0f64;
                loop {
                    let i = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n_items {
                        break;
                    }
                    // thread::scope 会把 worker 的展开改写成普通 panic, 取消
                    // 载荷在这里接住, 回到调用线程再抛。
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        job(i, &mut *s)
                    }));
                    match res {
                        Ok(Ok(d)) => my += d,
                        Ok(Err(e)) => errs_ref.lock().unwrap_or_else(|e| e.into_inner()).push((i, e)),
                        Err(payload) => {
                            if payload.downcast_ref::<crate::UserCancel>().is_none() {
                                std::panic::resume_unwind(payload);
                            }
                            cancelled_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                            break;
                        }
                    }
                }
                sums_ref.lock().unwrap_or_else(|e| e.into_inner()).push(my);
            });
        }
    });
    if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        crate::cancel_unwind();
    }
    let mut errs = errs.into_inner().unwrap_or_else(|e| e.into_inner());
    if errs.is_empty() {
        Ok(sums.into_inner().unwrap_or_else(|e| e.into_inner()))
    } else {
        errs.sort_by_key(|(i, _)| *i);
        Err(errs.remove(0).1)
    }
}

/// 断点续跑模式的累积: 按批并行, 批间 (此时没有任何线程在写 BandStore)
/// 距上次存盘满 `interval_secs` 秒才提交一次。一次存盘要整份复制并
/// 校验中间数据 (12MP 约 600MB), 此前每个单元都存, 耗时是计算的数倍。
/// 未提交的单元在续跑时从上一份快照重做。
fn run_checkpointed(
    pending: &[usize],
    threads: usize,
    src: &dyn LinearSource,
    job: &(dyn Fn(usize, &mut dyn LinearSource) -> LRes<f64> + Sync),
    interval_secs: u64,
    mut commit: impl FnMut(&[usize]) -> LRes<()>,
) -> LRes<Vec<f64>> {
    let mut decode = 0.0f64;
    let mut unsaved: Vec<usize> = Vec::new();
    let mut last = std::time::Instant::now();
    for batch in pending.chunks(threads.max(1)) {
        let part = par_for_each_src(batch.len(), threads, src, &|k, s| job(batch[k], s))?;
        decode += part.iter().cloned().fold(0.0f64, f64::max);
        unsaved.extend_from_slice(batch);
        if last.elapsed().as_secs() >= interval_secs {
            commit(&unsaved)?;
            unsaved.clear();
            last = std::time::Instant::now();
        }
    }
    Ok(vec![decode])
}

#[derive(Clone, Default)]
pub struct FrameInfo {
    pub index: i32,
    pub star_count: i32,
    pub level: i32,
    pub ok: bool,
    pub poly: bool,
    pub cubic: bool,
    pub chained: bool,
    pub pair_count: i32,
    pub median_residual: f64,
    pub raw: bool,
    pub transform: Option<Transform>,
    pub quality: FrameQuality,
    /// 3×3 分区对齐残差 (行主序, 上→下; NaN = 样本不足), 仅诊断用
    pub region_resid: Vec<f64>,
}

impl FrameInfo {
    pub fn new(index: i32) -> FrameInfo {
        FrameInfo {
            index,
            median_residual: f64::NAN,
            ..Default::default()
        }
    }
}

pub struct LinResult {
    /// 输入全部是已成像图片 (JPG/PNG): 输出不再做自动曝光与调性。
    pub rendered_input: bool,
    /// 去光污染把天光压到原来的几倍 (0 或 1 = 未压低)。
    pub sky_keep: f64,
    /// 保留下来的轨迹与事后去除补丁 (见 build_trail_patch)。
    pub trails: Vec<TrailInfo>,
    pub trail_patch: Vec<u8>,
    /// 星轨生长: 逐像素最后显著增长帧号 U16 平面 / 首帧底图 ARGB 平面; -1=无。
    pub growth_plane: i32,
    pub growth_base_plane: i32,
    pub w: i32,
    pub h: i32,
    pub store: Option<BandStore>,
    pub argb_plane: i32,
    pub lin16_planes: [i32; 3],
    /// 32 位浮点线性平面 (export_fits32 时); -1 = 无。
    pub lin32_planes: [i32; 3],
    /// 调性后的 16 位成品 (PNG16 导出用); -1 = 无。
    pub disp16_planes: [i32; 3],
    pub weak_mask_plane: i32,
    /// 直线轨迹诊断文案 (卫星/飞机; 只报告, 见 satellite.rs)
    pub line_diag: String,
    pub summary: String,
    pub frames: Vec<FrameInfo>,
    pub valid_frames: i32,
    pub skipped_frames: i32,
    pub skipped_indices: Vec<i32>,
    /// 被跳过帧的人话原因 (帧序号, 文案), 供界面直接展示。
    pub skipped_reasons: Vec<(i32, String)>,
    pub ref_star_count: i32,
    pub ref_level: i32,
    pub meteor_changed: i32,
    pub meteor_weak_changed: i32,
    pub meteor_enhance_level: i32,
    pub meteor_enhance_planned: i32,
    pub meteor_enhance_applied_px: i64,
    pub weak_candidates: i32,
    pub weak_kept_components: i32,
    pub weak_rejected_components: i32,
    pub purity_clip_applied: bool,
    /// v68.60 B-07 拒绝路径明示 (winsorized/legacy, 含 iters/k_w/
    /// 方差口径) 与 Pass B 样本保留/拒绝计数; 空=未做截断。
    pub reject_path: String,
    pub reject_kept: u64,
    pub reject_rejected: u64,
    pub mask_model: Option<Model>,
    pub mw_level: i32,
    pub flatten_max_corr: f64,
    pub frame_sources: Vec<String>,
    pub clip_reconstructed: i32,
    pub star_clip_reconstructed: i32,
    pub star_clip_cores: i32,
    pub cascade_reconstructed: i32,
    pub cascade_cores: i32,
    pub diffuse_lifted: i32,
    pub diffuse_blobs: i32,
    pub spike_cleaned: i32,
    pub fp_flagged: i32,
    pub store_peak_bytes: i64,
    /// v3.1.4: 堆栈域色度收缩调整过的像素数 (R 通道 |ΔC|>1e-5 计数)。
    pub chroma_managed_px: i64,
    /// 单通道彩点抑制改写的 (像素,通道) 数 (0 = 未开启或无命中)。
    /// v3.1.4: 逐帧色度归一化实际应用的帧数 (参考帧不计)。
    pub chroma_frames: i32,
    /// v3.1.4-diag: 分阶段计时 (秒)。只读 Instant 打点, 不参与任何
    /// 计算与产物; 由 job 层组装成摘要的耗时行 (见 job.rs)。
    /// decode = begin_frame/begin_band_frame (Bayer 解码+热像素过滤+
    /// 读文件); detect = 检测相位其余部分 (代理构建/去马赛克/检测);
    /// align = 对齐规划 (含逐帧色度校正格生成); accum = 累加两趟
    /// (不含其中解码) + 流星融合; post = 组装后期全段 (含 mw /
    /// chroma / recon 子项); export = 16 位快照 (job 层再加平面物化);
    /// total = stack_aligned_inner 墙钟。
    pub phase_decode: f64,
    pub phase_detect: f64,
    pub phase_align: f64,
    pub phase_accum: f64,
    /// 累积段细分 (只读打点, 供耗时行): 逐帧叠加 / 融合前背景层+削顶重建 / 主档流星融合 / 弱信号融合。
    pub phase_accum_pass: f64,
    pub phase_fuse_bg: f64,
    pub phase_fuse_main: f64,
    pub phase_fuse_weak: f64,
    pub phase_post: f64,
    pub phase_mw: f64,
    pub phase_chroma: f64,
    pub phase_recon: f64,
    /// v3.1.6 线四: 后期子项细分 (纯净平滑 / 背景拉平 / 尖峰清理 /
    /// 末端调性+色度降噪), 与 mw/chroma/recon 并列, 均含在 post 内。
    pub phase_purity: f64,
    pub phase_flat: f64,
    pub phase_spike: f64,
    pub phase_tone: f64,
    pub phase_ground: f64,
    pub phase_export: f64,
    pub phase_total: f64,
    /// 星轨模式无分阶段 (仅 decode/export/total 有意义)。
    pub phase_trails: bool,
    /// v3.1.6 线三: 自检 JSON (引擎在组装末端算; 空 = 未产出,
    /// job 层补 unsupported_mode; "{\"status\":\"disabled\"}" = 关)。
    pub selfcheck_json: String,
    pub selfcheck_secs: f64,
    /// 检查点因空间不足被自动关闭的原因 (空 = 未发生)。job 层
    /// 转 checkpoint_unavailable_b64, 界面明确提示, 不静默。
    pub checkpoint_unavailable: String,
    /// v68.32 SPCC 结果 (空=未启用): label 必须透传界面
    /// (gaia-bprp-regression / approx-starcolor-not-spcc)。
    pub spcc_label: String,
    pub spcc_solved: bool,
    pub spcc_gains: [f64; 3],
    pub spcc_n_stars: i32,
    /// 解算内点数/残差中位 px (降采样标定平面口径; 0/NaN=无解)。
    pub spcc_inliers: i32,
    pub spcc_resid_med_px: f64,
    pub spcc_requested: bool,
    pub spcc_unavailable_reason: String,
    /// HDR diag: requested=开关开; effective=检出真实曝光差且增益已
    /// 匹配 (饱和权重+高光滚降随之生效); groups=曝光组描述 (EV 相对
    /// 参考帧 ×帧数); gain_min/max 含参考帧 1.0。
    pub hdr_requested: bool,
    pub hdr_effective: bool,
    pub hdr_groups: String,
    pub hdr_gain_min: f32,
    pub hdr_gain_max: f32,
    pub hdr_gain_exif: usize,
    pub hdr_gain_flux: usize,
    /// v68.45 drizzle 结果 (scale=0 未启用): 倍数/pixfrac/亚像素
    /// 抖动圆标准差 (px)/4x4 相位格占用数, job 层透传 diag。
    pub drizzle_scale: f32,
    pub drizzle_pixfrac: f32,
    pub drizzle_jitter_std: [f64; 2],
    pub drizzle_phase_bins: usize,
    /// 实际生效的重采样核机器名 (bilinear/cubic/lanczos3;
    /// drizzle 开启时为 "drizzle", 星轨无 warp 时为 "none")。
    /// job 层恒写 result interp_kernel 并进 summary, 不靠猜。
    pub interp_kernel: String,
    pub interp_kernel_requested: String,
    /// 审计 Phase2-1 检测路径 diag (恒写): linear-hires / gamma-proxy,
    /// 检测代理尺寸, 逐帧星数 min/max, 形状/饱和剔除与分峰净增总量。
    pub detect_path: String,
    pub detect_pw: i32,
    pub detect_ph: i32,
    pub detect_stars_min: i32,
    pub detect_stars_max: i32,
    pub detect_rejected_shape: i32,
    pub detect_rejected_sat: i32,
    pub detect_split_added: i32,
    /// 筛片 diag (恒写, screen=0 时空/na): 分项分/动作/原因/基线/计数/撤销。
    pub frame_score: String,
    pub frame_action: String,
    pub exclude_reason: String,
    pub score_baseline: String,
    pub screen_counts: String,
    pub screen_undo_diag: String,
    /// 筛片 history 三元组 diag (恒写): requested=spec 给了 >0 基线,
    /// effective=history 臂实际参与判定, reason 明示未生效原因。
    pub screen_history_requested: bool,
    pub screen_history_effective: bool,
    pub screen_history_reason: String,
    pub screen_history_score: f32,
    /// 背景提取 diag (恒写): requested/effective + 格数/修正/平坦度。
    pub bg_extract_requested: bool,
    pub bg_extract_effective: bool,
    pub bg_extract_diag: String,
    /// 缩星候选 diag (恒写): requested/effective/reason + 档位参数。
    pub star_shrink_requested: bool,
    pub star_shrink_effective: bool,
    pub star_shrink_reason: String,
    pub star_shrink_diag: String,
    pub s1exceed_requested: bool,
    pub s1exceed_effective: bool,
    pub s1exceed_reason: String,
    pub s1exceed_diag: String,
    /// AI 降噪 + 双开链路 diag (恒写)。
    pub ai_denoise_requested: bool,
    pub ai_denoise_effective: bool,
    pub ai_denoise_reason: String,
    pub ai_denoise_diag: String,
    pub ai_chain_diag: String,
}

impl Default for LinResult {
    fn default() -> Self {
        LinResult {
            sky_keep: 0.0,
            rendered_input: false,
            w: 0,
            h: 0,
            store: None,
            trails: Vec::new(),
            trail_patch: Vec::new(),
            growth_plane: -1,
            growth_base_plane: -1,
            argb_plane: -1,
            lin16_planes: [-1; 3],
            lin32_planes: [-1; 3],
            disp16_planes: [-1; 3],
            weak_mask_plane: -1,
            summary: String::new(),
            line_diag: String::new(),
            frames: Vec::new(),
            valid_frames: 0,
            skipped_frames: 0,
            skipped_indices: Vec::new(),
            skipped_reasons: Vec::new(),
            ref_star_count: 0,
            ref_level: 0,
            meteor_changed: 0,
            meteor_weak_changed: 0,
            meteor_enhance_level: 0,
            meteor_enhance_planned: 0,
            meteor_enhance_applied_px: 0,
            weak_candidates: 0,
            weak_kept_components: 0,
            weak_rejected_components: 0,
            purity_clip_applied: false,
            reject_path: String::new(),
            reject_kept: 0,
            reject_rejected: 0,
            mask_model: None,
            mw_level: 0,
            flatten_max_corr: 0.0,
            frame_sources: Vec::new(),
            clip_reconstructed: 0,
            star_clip_reconstructed: 0,
            star_clip_cores: 0,
            cascade_reconstructed: 0,
            cascade_cores: 0,
            diffuse_lifted: 0,
            diffuse_blobs: 0,
            spike_cleaned: 0,
            fp_flagged: 0,
            store_peak_bytes: 0,
            chroma_managed_px: 0,
            chroma_frames: 0,
            phase_decode: 0.0,
            phase_detect: 0.0,
            phase_align: 0.0,
            phase_accum: 0.0,
            phase_accum_pass: 0.0,
            phase_fuse_bg: 0.0,
            phase_fuse_main: 0.0,
            phase_fuse_weak: 0.0,
            phase_post: 0.0,
            phase_mw: 0.0,
            phase_chroma: 0.0,
            phase_recon: 0.0,
            phase_purity: 0.0,
            phase_flat: 0.0,
            phase_spike: 0.0,
            phase_tone: 0.0,
            phase_ground: 0.0,
            phase_export: 0.0,
            phase_total: 0.0,
            phase_trails: false,
            selfcheck_json: String::new(),
            selfcheck_secs: 0.0,
            checkpoint_unavailable: String::new(),
            spcc_label: String::new(),
            spcc_solved: false,
            spcc_gains: [1.0, 1.0, 1.0],
            spcc_n_stars: 0,
            spcc_inliers: 0,
            spcc_resid_med_px: f64::NAN,
            spcc_requested: false,
            spcc_unavailable_reason: String::new(),
            hdr_requested: false,
            hdr_effective: false,
            hdr_groups: String::new(),
            hdr_gain_min: 1.0,
            hdr_gain_max: 1.0,
            hdr_gain_exif: 0,
            hdr_gain_flux: 0,
            drizzle_scale: 0.0,
            drizzle_pixfrac: 0.0,
            drizzle_jitter_std: [0.0, 0.0],
            drizzle_phase_bins: 0,
            interp_kernel: "bilinear".to_string(),
            interp_kernel_requested: "default".to_string(),
            detect_path: String::new(),
            detect_pw: 0,
            detect_ph: 0,
            detect_stars_min: 0,
            detect_stars_max: 0,
            detect_rejected_shape: 0,
            detect_rejected_sat: 0,
            detect_split_added: 0,
            frame_score: String::new(),
            frame_action: String::new(),
            exclude_reason: String::new(),
            score_baseline: String::new(),
            screen_counts: String::new(),
            screen_undo_diag: String::new(),
            screen_history_requested: false,
            screen_history_effective: false,
            screen_history_reason: String::new(),
            screen_history_score: 0.0,
            bg_extract_requested: false,
            bg_extract_effective: false,
            bg_extract_diag: String::new(),
            star_shrink_requested: false,
            star_shrink_effective: false,
            star_shrink_reason: String::new(),
            star_shrink_diag: String::new(),
            s1exceed_requested: false,
            s1exceed_effective: false,
            s1exceed_reason: String::new(),
            s1exceed_diag: String::new(),
            ai_denoise_requested: false,
            ai_denoise_effective: false,
            ai_denoise_reason: String::new(),
            ai_denoise_diag: String::new(),
            ai_chain_diag: String::new(),
        }
    }
}

// ================= 主流程 =================

fn checked_stack_pixels(w: i32, h: i32) -> LRes<usize> {
    if w <= 0 || h <= 0 {
        return Err(format!("无效图像尺寸: {}x{}", w, h));
    }
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or("图像像素数量溢出")?;
    if pixels > i32::MAX as usize {
        return Err(format!("图像尺寸过大: {}x{}", w, h));
    }
    Ok(pixels)
}

fn meteor_mode_options(opt: &LinOptions) -> LinOptions {
    let mut resolved = opt.clone();
    resolved.meteor = true;
    resolved
}

pub fn stack(
    src: &mut dyn LinearSource,
    opt: &LinOptions,
    prog: &mut Prog,
) -> LRes<LinResult> {
    match opt.mode {
        MODE_LANDSCAPE | MODE_SKY | MODE_TRAILS | MODE_METEOR => {},
        other => return Err(format!("不支持的摄影模式编号: {}", other)),
    }
    let (w, h) = (src.width(), src.height());
    checked_stack_pixels(w, h)?;
    // v68.45 drizzle 组合校验 (明确报错, 不静默降级): 仅纯天空
    // 深空档; 部分冻结/HDR 的选区/饱和权重语义未移植到网格。
    let drizzle_cfg = DrizzleCfg::from_opt(opt);
    if let Some(cfg) = drizzle_cfg {
        if opt.mode != MODE_SKY {
            return Err("drizzle 仅支持纯天空 (深空) 模式, 请切换模式或关闭 drizzle".to_string());
        }
        if opt.partial_mode != PARTIAL_AVG || opt.hdr_bracket {
            return Err("drizzle 与部分冻结/HDR 包围曝光暂不能同时开启, 请关闭其一".to_string());
        }
        let (gw, gh) = cfg.grid_dims(w, h);
        if gw as i64 * gh as i64 > 220_000_000 {
            return Err(format!(
                "drizzle {:.1}x 输出 {}x{} 超过 2.2 亿像素上限, 请降低倍数",
                cfg.scale, gw, gh
            ));
        }
    }
    // posts 空间半径按网格倍数缩放 (关时恒 1.0, 逐字节不变)。
    posts::set_grid_scale(drizzle_cfg.map(|c| c.scale).unwrap_or(1.0));
    if src.count() <= 0 {
        return Err("没有可处理的图像帧".to_string());
    }
    // 彗星预平移不进检查点 journal (plan 序列化未含 pre_shift):
    // 带偏移时强制关检查点, 避免续算静默丢平移。job=comet 本就
    // 不传检查点键, 此守卫覆盖 spec 直传 frame_offsets 的情形。
    let comet_opt;
    let opt = if !opt.frame_offsets.is_empty() && opt.checkpoint_dir.is_some() {
        comet_opt = {
            let mut o = opt.clone();
            o.checkpoint_dir = None;
            o.checkpoint_fingerprint.clear();
            o
        };
        &comet_opt
    } else {
        opt
    };
    match opt.mode {
        MODE_TRAILS => stack_trails(src, opt, prog),
        MODE_METEOR => {
            // Keep meteor photography distinct from generic sky stacking at the
            // engine boundary. The dedicated workflow must not silently lose its
            // defining fusion stage if a caller omits the meteor option.
            let meteor_opt = meteor_mode_options(opt);
            stack_aligned(src, &meteor_opt, prog, false)
        }
        MODE_SKY => stack_aligned(src, opt, prog, false),
        _ => stack_aligned(src, opt, prog, true),
    }
}

/// 检查点峰值估算 (B/px): 保存瞬间旧/新两代 generation 并存,
/// 每代约 50 B/px (实测 4 张 NEF 两代 2,336 MiB ≈ 100 B/px,
/// 见 cache-threshold PEAK-REPORT); 紫色修复①剪影因子平面
/// (F32) 随 journal 持久化, 两代再加 8 B/px, 故 108。

/// 紫色双修复开关: 默认开; 环境变量设为 "0" 才关 (验收 A/B 用)。
/// SF_PURPLE_CARVE=0 / SF_PURPLE_TONE=0 分别关闭①/②, 两者全关
/// 时产物与修复前逐字节相同。
pub(super) fn purple_enabled(name: &str) -> bool {
    std::env::var(name).map(|v| v != "0").unwrap_or(true)
}

/// v68.37 M42 专项诊断: SF_DUMP_STAGES=<dir> 时把各后期段后的线性
/// 三平面 dump 成 f32 LE (<dir>/<stage>{r,g,b}.f32)。默认关, 数值零影响。
pub(super) fn dump_stage_s(store: &mut BandStore, p_img: [i32; 3], w: i32, h: i32, stage: &str) {
    if let Ok(dir) = std::env::var("SF_DUMP_STAGES") {
        let _ = std::fs::create_dir_all(&dir);
        for (c, nm) in ["r", "g", "b"].iter().enumerate() {
            dump_mask_plane_s(store, p_img[c], w, h, &format!("{dir}/{stage}{nm}.f32"));
        }
    }
}
pub(crate) const CHECKPOINT_BYTES_PER_PIXEL: i64 = 108; // 含紫色修复①剪影因子 F32 平面 (两代 +8 B/px)

/// 检查点单独空间判定: 可用空间须覆盖解码缓存门槛基线
/// (space_reserved_bytes, job 层已算) 之外再加检查点估算。
/// 不够时优先保解码缓存、自动关检查点 (任务照常完成, 只是
/// 中断后不能续算), 并返回要写进摘要/UI 的原因; 够时返回
/// 已启用说明行。free<=0 (statvfs 失败) 时不关, 维持旧行为。
/// 返回 (是否启用, 摘要行, unavailable 原因)。
pub(crate) fn checkpoint_space_decision(
    w: i32,
    h: i32,
    reserved_bytes: i64,
    free_bytes: i64,
) -> (bool, String, String) {
    let px = w as i64 * h as i64;
    let ckpt_est = px * CHECKPOINT_BYTES_PER_PIXEL;
    let base = if reserved_bytes > 0 {
        reserved_bytes
    } else {
        px * 64 + (256 << 20)
    };
    let total = base + ckpt_est;
    if free_bytes > 0 && free_bytes < total {
        let why = format!(
            "检查点因空间不足已关闭 (可用空间 {} MB, 解码缓存与临时文件约需 {} MB, 检查点另需约 {} MB; 优先保留解码缓存, 本次中断后无法续算)",
            free_bytes >> 20,
            base >> 20,
            ckpt_est >> 20
        );
        (false, format!("检查点: 已关闭 ({})\n", why), why)
    } else {
        (
            true,
            format!(
                "检查点: 已启用 (断点续算, 保存峰值另需约 {} MB 空间)\n",
                ckpt_est >> 20
            ),
            String::new(),
        )
    }
}

fn stack_aligned(
    src: &mut dyn LinearSource,
    opt: &LinOptions,
    prog: &mut Prog,
    landscape: bool,
) -> LRes<LinResult> {
    let n = src.count();
    let (w, h) = (src.width(), src.height());
    // v68.45 drizzle: BandStore/结果尺寸为输出网格; 检测/对齐仍
    // 原生尺寸 (inner 内处理)。关时 gw=w, gh=h 逐字节不变。
    let drizzle_cfg = DrizzleCfg::from_opt(opt);
    let (gw, gh) = drizzle_cfg.map(|c| c.grid_dims(w, h)).unwrap_or((w, h));
    let mut r = LinResult::default();
    r.w = gw;
    r.h = gh;
    if let Some(cfg) = drizzle_cfg {
        r.drizzle_scale = cfg.scale;
        r.drizzle_pixfrac = cfg.pixfrac;
    }
    // 实际核: drizzle 的 drop 核替代 warp 重采样, 明示为 drizzle
    // 而非请求的 warp 核, 避免 diag 对账误读。
    r.interp_kernel_requested = opt.interp_kernel_requested.clone();
    r.interp_kernel = if drizzle_cfg.is_some() {
        "drizzle".to_string()
    } else {
        opt.interp_kernel.name().to_string()
    };
    r.bg_extract_requested = opt.bg_extract;
    if opt.bg_extract {
        r.bg_extract_diag = "not_applied".to_string();
    }
    r.frame_sources = (0..n).map(|i| src.source_label(i).to_string()).collect();
    r.rendered_input = (0..n).all(|i| !src.is_raw(i) && !src.is_linear_data(i));
    let mut sum = String::new();
    sum.push_str(&format!("线性堆栈: {} 张 · {}×{}\n", n, w, h));
    if let Some(cfg) = drizzle_cfg {
        sum.push_str(&format!(
            "drizzle: {:.1}× 输出 {}×{} (pixfrac {:.2}, drop 重叠核积累, 权重图归一)\n",
            cfg.scale, gw, gh, cfg.pixfrac
        ));
        if opt.mask_paint.is_some() || opt.semantic_mask.is_some() {
            sum.push_str("drizzle: 手动蒙版/AI 语义蒙版在深空 drizzle 下不生效 (纯天空无地景冻结)\n");
        }
    }
    sum.push_str(&format!(
        "重采样核: {} (requested={})\n",
        r.interp_kernel, r.interp_kernel_requested
    ));
    if !opt.interp_kernel_note.is_empty() {
        sum.push_str(&format!("重采样核提示: {}\n", opt.interp_kernel_note));
    }
    sum.push_str(&fallback_note(src));

    // 检查点单独空间判定 (任务开始、缓存/BandStore 写入前):
    // 空间不够优先保解码缓存、自动关检查点并明示, 不让任务
    // 死在中途保存。判定与缓存门槛分开算, 摘要分别报结论。
    let mut opt_owned: Option<LinOptions> = None;
    // 部分冻结/HDR/drizzle: journal 几何/槽位不扩版, 禁用检查点 (摘要明示)。
    if (opt.partial_mode != PARTIAL_AVG || opt.hdr_bracket || drizzle_cfg.is_some())
        && opt.checkpoint_dir.is_some() && opt.checkpoint_fingerprint.len() >= 64 {
        let why = if drizzle_cfg.is_some() {
            "drizzle 开启时检查点已关闭 (journal 为原生几何, 本次中断后无法续算)".to_string()
        } else {
            "部分冻结/HDR 开启时检查点已关闭 (journal 槽位已满, 本次中断后无法续算)".to_string()
        };
        sum.push_str(&format!("检查点: 已关闭 ({})\n", why));
        r.checkpoint_unavailable = why;
        let mut cloned = opt.clone();
        cloned.checkpoint_dir = None;
        cloned.checkpoint_fingerprint.clear();
        opt_owned = Some(cloned);
    } else if opt.checkpoint_dir.is_some() && opt.checkpoint_fingerprint.len() >= 64 {
        let free_temp = statvfs_free(&opt.temp_dir);
        let free_ckpt = opt
            .checkpoint_dir
            .as_deref()
            .map(statvfs_free)
            .unwrap_or(0);
        let free = match (free_temp, free_ckpt) {
            (a, b) if a > 0 && b > 0 => a.min(b),
            (a, _) if a > 0 => a,
            (_, b) => b,
        };
        let (enabled, line, why) =
            checkpoint_space_decision(w, h, opt.space_reserved_bytes, free);
        sum.push_str(&line);
        if !enabled {
            r.checkpoint_unavailable = why;
            let mut cloned = opt.clone();
            cloned.checkpoint_dir = None;
            cloned.checkpoint_fingerprint.clear();
            opt_owned = Some(cloned);
        }
    }
    let opt = opt_owned.as_ref().unwrap_or(opt);

    let mut store = new_band_store(opt, gw, gh)?;
    let result = stack_aligned_inner(src, opt, prog, landscape, &mut store, &mut r, &mut sum);
    match result {
        Ok(()) => {
            r.store_peak_bytes = store.peak_bytes();
            r.store = Some(store);
            r.summary = sum;
            Ok(r)
        }
        Err(e) => {
            store.close();
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// 应用内自检阶段 (从 stack_aligned_inner 原样拆出, 只读度量, 不动任何平面)。
#[allow(clippy::too_many_arguments)]
fn selfcheck_phase(
    opt: &LinOptions,
    landscape: bool,
    r: &mut LinResult,
    store: &mut BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    ref_stars: &[Star],
    w: i32,
    h: i32,
    valid: i32,
    phases: [f64; 8],
) {
    // ---- v3.1.6 线三: 应用内自检 (只读度量, 不动任何平面;
    // 开/关产物逐字节一致)。规格 SELFCHECK_SPEC.md。
    if opt.selfcheck && std::env::var_os("SF_NO_SELFCHECK").is_none() {
        let mut diag_parts: Vec<&str> = Vec::new();
        if std::env::var_os("SF_NO_A1").is_some() {
            diag_parts.push("no_a1");
        }
        if std::env::var_os("SF_NO_CHROMA_STACK").is_some() {
            diag_parts.push("no_chroma_stack");
        }
        let sc_params = crate::selfcheck::ScParams {
            mode: if landscape {
                "linear_landscape".to_string()
            } else {
                "linear_full".to_string()
            },
            input_kind: if r.frame_sources.iter().all(|s| s == "RAW") {
                "raw".to_string()
            } else {
                "mixed".to_string()
            },
            diag_mode: diag_parts.join("+"),
            valid_frames: valid,
            mw_level: opt.mw_enhance,
            enhance_mode: opt.enhance_mode,
            purity: opt.purity,
            chroma_stack: opt.chroma_manage
                && opt.chroma_stack
                && std::env::var_os("SF_NO_CHROMA_STACK").is_none(),
            meteor_changed: r.meteor_changed as i64,
            meteor_weak_changed: r.meteor_weak_changed as i64,
            weak_candidates: r.weak_candidates as i64,
            weak_kept: r.weak_kept_components as i64,
            weak_rejected: r.weak_rejected_components as i64,
            spike_cleaned: r.spike_cleaned as i64,
            chroma_managed_px: r.chroma_managed_px,
            chroma_frames: r.chroma_frames as i64,
            clip_reconstructed: r.clip_reconstructed as i64,
            star_clip_reconstructed: r.star_clip_reconstructed as i64,
            store_peak_mb: store.peak_bytes() as f64 / 1048576.0,
            phases,
        };
        let t_sc = std::time::Instant::now();
        r.selfcheck_json = crate::selfcheck::run_selfcheck(
            store,
            p_img,
            p_argb,
            &ref_stars,
            w,
            h,
            &sc_params,
        );
        r.selfcheck_secs = t_sc.elapsed().as_secs_f64();
    } else {
        r.selfcheck_json = "{\"status\":\"disabled\"}".to_string();
    }
}

/// 摘要文本组装 (纯文案, 只读; 自 stack_aligned_inner 原样抽出, 数值零影响)。
#[allow(clippy::too_many_arguments)]
fn summary_phase(
    sum: &mut String,
    opt: &LinOptions,
    landscape: bool,
    infos: &[FrameInfo],
    acc: &LAccum,
    changed: &[i32; 5],
    flat_corr: f64,
    r: &LinResult,
    store: &BandStore,
    failed_indices: &[i32],
) {
    let med_res = median_residual(infos);
    sum.push_str(&format!(
        "线程: 解码 {} / 其余 {} (系统可用内存 {} MB)\n",
        par_threads_decode(opt),
        par_threads(opt),
        mem_avail_mb()
    ));
    sum.push_str(&format!("成功对齐 {} 张", acc.valid));
    if acc.skipped > 0 {
        sum.push_str(&format!(", 跳过 {} 张", acc.skipped));
    }
    sum.push('\n');
    if med_res >= 0.0 {
        sum.push_str(&format!("对齐中位残差: {:.2} px\n", med_res));
    }
    {
        let (mut na, mut nt, mut sb, mut sa, mut cnt, mut nf, mut sf) = (0, 0, 0.0f64, 0.0f64, 0, 0, 0.0f64);
        for f in infos.iter() {
            if let Some(t) = &f.transform {
                if t.edge_dbg[0].is_finite() {
                    nt += 1;
                    if t.edge_dbg[0] as i32 == 1 {
                        na += 1;
                    }
                    if t.edge_dbg[4] as i32 == 1 {
                        nf += 1;
                    }
                    sf += t.edge_dbg[5] as f64;
                    sb += t.edge_dbg[1] as f64;
                    sa += t.edge_dbg[2] as f64;
                    cnt += 1;
                }
            }
        }
        if cnt > 0 {
            sum.push_str(&format!(
                "[诊断] 边带(外圈8%)星点2px匹配率: 平均 {:.1}% → 边缘延伸后 {:.1}% (采用 {}/{} 帧) → 细局部场后 {:.1}% (采用 {} 帧)\n",
                100.0 * sb / cnt as f64,
                100.0 * sa / cnt as f64,
                na,
                nt,
                100.0 * sf / cnt as f64,
                nf
            ));
        }
    }
    {
        let n_lens = infos.iter().filter(|f| f.ok && f.transform.as_ref().map_or(false, |t| t.lens.is_some())).count();
        if n_lens > 0 {
            sum.push_str(&format!("镜头畸变对齐模型: {} 帧采用\n", n_lens));
        }
    }
    // 分区对齐残差 (3×3, 上→下): 整体中位看不出边缘/四角的系统误差
    {
        let cell_med = |sel: &dyn Fn(&FrameInfo) -> bool| -> ([f64; 9], usize) {
            let mut out = [f64::NAN; 9];
            let mut cnt = 0usize;
            for c in 0..9 {
                let mut v: Vec<f64> = infos
                    .iter()
                    .filter(|f| f.ok && f.region_resid.len() == 9 && sel(f))
                    .map(|f| f.region_resid[c])
                    .filter(|x| x.is_finite())
                    .collect();
                if !v.is_empty() {
                    v.sort_by(|a, b| a.total_cmp(b));
                    out[c] = v[v.len() / 2];
                }
            }
            for f in infos.iter() {
                if f.ok && f.region_resid.len() == 9 && sel(f) {
                    cnt += 1;
                }
            }
            (out, cnt)
        };
        let fmt = |x: f64| if x.is_finite() { format!("{:.2}", x) } else { "-".to_string() };
        let (all, n_all) = cell_med(&|_| true);
        if n_all > 0 {
            sum.push_str(&format!(
                "分区对齐残差 (3×3 中位 px, 上→下): {} {} {} / {} {} {} / {} {} {}\n",
                fmt(all[0]), fmt(all[1]), fmt(all[2]), fmt(all[3]), fmt(all[4]), fmt(all[5]),
                fmt(all[6]), fmt(all[7]), fmt(all[8])
            ));
            let (dir, n_dir) = cell_med(&|f| !f.chained);
            let (chn, n_chn) = cell_med(&|f| f.chained);
            if n_chn > 0 && n_dir > 0 {
                sum.push_str(&format!(
                    "  下行 直接对齐 {} 帧: {} {} {} | 链式对齐 {} 帧: {} {} {}\n",
                    n_dir, fmt(dir[6]), fmt(dir[7]), fmt(dir[8]), n_chn, fmt(chn[6]), fmt(chn[7]), fmt(chn[8])
                ));
            }
        }
    }
    if landscape {
        sum.push_str("模式: 线性天空堆栈 + 地面冻结\n");
        if opt.remove_gradient {
            sum.push_str("光污染梯度: 已去除 (线性域)\n");
        }
        if opt.ground_denoise {
            sum.push_str("地面降噪: 已开启 (多帧时序截尾均值, 未对齐坐标)\n");
        }
    } else {
        sum.push_str("模式: 线性全图星点对齐堆栈\n");
    }
    if opt.meteor {
        sum.push_str(&meteor_summary(changed));
        sum.push_str(&r.line_diag);
    }
    sum.push_str(&purity_summary(opt, acc));
    if opt.chroma_nr > 0 {
        sum.push_str(&format!("彩噪抑制: 色度收缩档位 {}\n", opt.chroma_nr));
    }
    if opt.deepsky {
        sum.push_str("深空档: 弱星云调性拉伸 + 背景只做粗网格拉平 (跳过 256px 天光减除, 防星云被当背景扣除)\n");
    }
    if opt.bg_extract {
        sum.push_str(&format!(
            "背景梯度提取: requested=1 effective={} ({})\n",
            if r.bg_extract_effective { 1 } else { 0 },
            r.bg_extract_diag
        ));
    }
    if !landscape && opt.remove_gradient && opt.sky_flatten {
        // 深空档 glow 减除被跳过 (防星云被当背景扣除, SF_DEEPSKY_GLOW=1
        // 才放行): 摘要须明示跳过, 不得报强度档已执行误导对账。
        let glow_skipped = opt.deepsky && opt.gradient_level >= 1
            && std::env::var("SF_DEEPSKY_GLOW").map(|v| v != "1").unwrap_or(true);
        if glow_skipped {
            sum.push_str(&format!(
                "去光污染: 粗网格拉平已执行 (校正峰值 {:.0}%); 深空档天光 glow 减除已跳过 (强度档 {} 未施加, 防星云被当背景扣除)\n",
                flat_corr * 100.0,
                ["轻", "标准", "强"][opt.gradient_level.clamp(0, 2) as usize]
            ));
        } else {
            sum.push_str(&format!(
                "去光污染: 已执行 ({}, 粗网格校正峰值 {:.0}%)\n",
                ["轻", "标准", "强"][opt.gradient_level.clamp(0, 2) as usize],
                flat_corr * 100.0
            ));
        }
    }
    if opt.star_shrink_nox {
        sum.push_str(&format!(
            "缩星(noX候选R5+中心窗+f0.60): requested=1 effective={} ({}{}); 翼部收益未保留 (R5 门控外翼裙不处理), 验收线未定\n",
            if r.star_shrink_effective { 1 } else { 0 },
            if r.star_shrink_reason.is_empty() { String::new() } else { format!("reason={} ", r.star_shrink_reason) },
            r.star_shrink_diag
        ));
    }
    if opt.ai_denoise {
        sum.push_str(&format!(
            "AI降噪(mi li候选): requested=1 effective={} ({}{}); 材料缺失时明示不静默替代, 双开A序降噪只施starless\n",
            if r.ai_denoise_effective { 1 } else { 0 },
            if r.ai_denoise_reason.is_empty() { String::new() } else { format!("reason={} ", r.ai_denoise_reason) },
            r.ai_denoise_diag
        ));
    }
    sum.push_str(&mw_summary(opt));
    sum.push_str(&enhance_summary(opt.enhance_mode));
    sum.push_str("色彩处理: 高光保色调性 + 色度降噪 (仅调性成品)\n");
    // v3.1.4-diag: 与上方施加点的环境开关保持一致 — SF_NO_CHROMA_STACK
    // 开时收缩未执行, 摘要不得误报已治理 (纯文案条件, 数值零影响)
    if opt.chroma_manage && opt.chroma_stack && std::env::var("SF_NO_CHROMA_STACK").is_err() {
        if r.chroma_frames > 0 {
            sum.push_str(&format!(
                "背景色度治理: 逐帧低频归一化 {} 帧 + 堆栈域色度收缩 (仅 R/B 色度, 亮度不变)\n",
                r.chroma_frames
            ));
        } else {
            sum.push_str("背景色度治理: 堆栈域色度收缩 (仅 R/B 色度, 亮度不变)\n");
        }
    }
    if opt.export_float {
        sum.push_str("16 位导出: PNG 为调性成品; TIFF/FITS 为线性堆栈 (调性映射前, 含融合与增强)\n");
    }
    if opt.export_fits32 {
        sum.push_str("32 位 FITS 导出: 线性堆栈浮点原值 (无 lin16 量化/钳顶)\n");
    }
    if r.clip_reconstructed > 0 {
        sum.push_str(&format!("高光削顶重建: 已修正 {} px\n", r.clip_reconstructed));
    }
    if r.star_clip_cores > 0 {
        sum.push_str(&format!(
            "星核削顶重建: 已修正 {} px ({} 颗星核)\n",
            r.star_clip_reconstructed, r.star_clip_cores
        ));
    }
    if r.cascade_cores > 0 {
        sum.push_str(&format!(
            "星核剖面级联恢复: 已修正 {} px ({} 颗星核)\n",
            r.cascade_reconstructed, r.cascade_cores
        ));
    }
    if r.diffuse_blobs > 0 {
        sum.push_str(&format!(
            "弥散亮区补色: 已修正 {} px ({} 个团块)\n",
            r.diffuse_lifted, r.diffuse_blobs
        ));
    }
    if r.spike_cleaned > 0 {
        sum.push_str(&format!("孤立尖峰清理: 已修正 {} px\n", r.spike_cleaned));
    }
    if r.fp_flagged > 0 {
        sum.push_str(&format!(
            "固定图样否决: 已标记 {} px (热像素/固定光源的融合注入已否决)\n",
            r.fp_flagged
        ));
    }
    sum.push_str(&format!(
        "临时文件峰值: 约 {} MB (带式存储, 保存后自动清理)\n",
        store.peak_bytes() >> 20
    ));
    if let Some(notice) = skip_notice(failed_indices, opt) {
        sum.push_str(&notice);
    }
}

/// 累加相位 (自 stack_aligned_inner 原样抽出, 数值零影响)。
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn accumulate_phase(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    acc: &mut LAccum,
    opt: &LinOptions,
    prog: &mut Prog,
    n: i32,
    w: i32,
    h: i32,
    gw: i32,
    gh: i32,
) -> LRes<()> {
    // drizzle 时检查点已在上层禁用, journal 恒空; 平面几何为网格。
    let drizzle_cfg = DrizzleCfg::from_opt(opt);
    let checkpoint = match (&opt.checkpoint_dir, opt.checkpoint_fingerprint.as_str()) {
        (Some(dir), fingerprint) if fingerprint.len() >= 64 => Some(CheckpointConfig {
            dir: dir.clone(),
            fingerprint: fingerprint.to_string(),
        }),
        _ => None,
    };
    let mut journal: Option<crate::linear_checkpoint::LinearJournal> = None;

    // Detection/alignment are intentionally rebuilt before this point. Their
    // result is deterministic for the same source/request identity; restoring
    // here avoids repeating the expensive pixel accumulation and clipping.
    if let Some(cfg) = checkpoint.as_ref() {
        std::fs::create_dir_all(&cfg.dir).map_err(|e| format!("创建线性检查点目录失败：{}", e))?;
        let journal_path = cfg.journal_path();
        if journal_path.exists() {
            let bundle = crate::linear_checkpoint_bundle::load_generation(
                &cfg.dir, &journal_path, &cfg.fingerprint,
            )?;
            if bundle.journal.width != gw as u32
                || bundle.journal.height != gh as u32
                || bundle.journal.frame_count != n as u32 {
                return Err("已有线性检查点的图像尺寸或帧数与当前任务不一致".into());
            }
            let (restored_store, restored_acc, restored_journal) = restore_accum_from_bundle(bundle)?;
            *store = restored_store;
            *acc = restored_acc;
            journal = Some(restored_journal);
        }
    }

    if journal.is_none() {
        acc.p_sum_r = store.alloc_zeroed(F32)?;
        acc.p_sum_g = store.alloc_zeroed(F32)?;
        acc.p_sum_b = store.alloc_zeroed(F32)?;
        acc.p_sum_w = store.alloc_zeroed(F32)?;
        if opt.purity || opt.meteor {
            acc.p_sum_sq = store.alloc_zeroed(F32)?;
            // v68.60 B-07: Winsorized 口径下预分配 SIGMA 槽平面装
            // 首样本偏移 K (finalize 原地转 σ); legacy 口径不预分配,
            // 与旧版平面布局逐字一致。临时空间 +4B/px (与 σ 平面
            // 同一平面提前占用, 峰值平面数不变, 只是占用时段提前)。
            acc.var_shifted = reject_cfg().winsor;
            if acc.var_shifted {
                acc.p_sig = store.alloc_zeroed(F32)?;
            }
        }
        if opt.meteor {
            acc.p_max_r = store.alloc_zeroed(F32)?;
            acc.p_max_g = store.alloc_zeroed(F32)?;
            acc.p_max_b = store.alloc_zeroed(F32)?;
            // U16: >255 帧时轨迹帧归属不再全撞入 255 桶 (临时平面 +1B/px, 仅流星档)。
            acc.p_arg = store.alloc_zeroed(U16)?;
        }
        if let Some(cfg) = checkpoint.as_ref() {
            let a_count = crate::linear_checkpoint::pass_a_work_unit_ranges(gh)?.len();
            let mut initial = checkpoint_journal_from_accum(
                acc, crate::linear_checkpoint::StackPhase::PassA, gw, gh, n,
                &cfg.fingerprint, vec![false; a_count], Vec::new(),
            )?;
            let generation = crate::linear_checkpoint_bundle::next_generation_id();
            crate::linear_checkpoint_bundle::save_generation(
                &cfg.dir, &cfg.journal_path(), store, &mut initial, &acc.plans, &generation,
            )?;
            journal = Some(initial);
        }
    }

    let current_phase = journal.as_ref().map(|j| j.phase);
    if current_phase.is_none() || current_phase == Some(crate::linear_checkpoint::StackPhase::PassA) {
        report(prog, acc.valid, n, "正在累加线性帧…");
        if let Some(dcfg) = drizzle_cfg {
            accumulate_pass_a_drizzle(src, store, acc, opt, &dcfg, w, h, gw, gh)?;
        } else if let (Some(cfg), Some(j)) = (checkpoint.as_ref(), journal.as_mut()) {
            accumulate_pass_a(src, store, acc, opt, w, h, Some(cfg), Some(j))?;
        } else {
            accumulate_pass_a(src, store, acc, opt, w, h, None, None)?;
        }
        if acc.p_fp_flag >= 0 {
            store.free_plane(acc.p_fp_flag);
            acc.p_fp_flag = -1;
        }
        // Finalization is a replayable phase. The last durable Pass A
        // generation still owns all sum planes, so an interruption here
        // restarts finalization from its beginning without partial-state reuse.
        finalize_pass_a(store, acc, gw, gh)?;
        // v68.36 诊断开关: SF_PURITY_CLIP=0 只关 sigma 截断第二遍
        // (purity 平滑保留), 用于分离 purity 两机制; 默认开, 逐字节不变。
        // v68.38 合并: 同时认 v68.37 的 SF_NO_SIGMA_CLIP (任一关即关)。
        let clip_env_on = std::env::var("SF_PURITY_CLIP").map(|v| v != "0").unwrap_or(true)
            && std::env::var("SF_NO_SIGMA_CLIP").is_err();
        let do_clip = opt.purity && acc.valid >= 4 && !opt.fast && clip_env_on;
        if let Some(cfg) = checkpoint.as_ref() {
            let a_done = crate::linear_checkpoint::pass_a_work_unit_ranges(gh)?
                .into_iter().map(|_| true).collect();
            let b_count = crate::linear_checkpoint::pass_b_work_unit_count(gh as u32);
            let b_done = if do_clip { vec![false; b_count] } else { Vec::new() };
            let phase = if do_clip {
                crate::linear_checkpoint::StackPhase::PassB
            } else {
                crate::linear_checkpoint::StackPhase::Complete
            };
            let mut next = checkpoint_journal_from_accum(
                acc, phase, gw, gh, n, &cfg.fingerprint, a_done, b_done,
            )?;
            let generation = crate::linear_checkpoint_bundle::next_generation_id();
            crate::linear_checkpoint_bundle::save_generation(
                &cfg.dir, &cfg.journal_path(), store, &mut next, &acc.plans, &generation,
            )?;
            journal = Some(next);
        }
    }

    let phase_after_a = journal.as_ref().map(|j| j.phase);
    if phase_after_a == Some(crate::linear_checkpoint::StackPhase::PassB)
        || (phase_after_a.is_none()
            && opt.purity
            && acc.valid >= 4
            && !opt.fast
            && std::env::var("SF_PURITY_CLIP").map(|v| v != "0").unwrap_or(true)
            && std::env::var("SF_NO_SIGMA_CLIP").is_err())
    {
        report(prog, acc.valid, n, "正在做 sigma 截断第二遍…");
        if let Some(dcfg) = drizzle_cfg {
            apply_sigma_clip_pass_b_drizzle(src, store, acc, opt, &dcfg, w, h, gw, gh)?;
        } else if let (Some(cfg), Some(j)) = (checkpoint.as_ref(), journal.as_mut()) {
            apply_sigma_clip_pass_b(src, store, acc, opt, w, h, Some(cfg), Some(j))?;
        } else {
            apply_sigma_clip_pass_b(src, store, acc, opt, w, h, None, None)?;
        }
    }

    // 流星融合需要逐像素 σ 平面; 其他模式在累积阶段结束后释放。
    if acc.p_sig >= 0 && !opt.meteor {
        store.free_plane(acc.p_sig);
        acc.p_sig = -1;
    }
    if let Some(cfg) = checkpoint.as_ref() {
        if journal.as_ref().map(|j| j.phase) != Some(crate::linear_checkpoint::StackPhase::Complete) {
            let a_done = crate::linear_checkpoint::pass_a_work_unit_ranges(gh)?
                .into_iter().map(|_| true).collect();
            let b_count = crate::linear_checkpoint::pass_b_work_unit_count(gh as u32);
            let b_done = if acc.clip_applied { vec![true; b_count] } else { Vec::new() };
            let mut complete = checkpoint_journal_from_accum(
                acc, crate::linear_checkpoint::StackPhase::Complete, gw, gh, n,
                &cfg.fingerprint, a_done, b_done,
            )?;
            let generation = crate::linear_checkpoint_bundle::next_generation_id();
            crate::linear_checkpoint_bundle::save_generation(
                &cfg.dir, &cfg.journal_path(), store, &mut complete, &acc.plans, &generation,
            )?;
            let _ = complete;
        }
    }
    Ok(())
}

/// SPCC 标定 (tone_phase 用): 物化降采样线性平面 -> 解算+回归;
/// 无解回退近似星色。返回 (label, solved, gains, n_stars, 内点, 残差中位px)。
fn spcc_calibrate_tone(
    store: &mut BandStore,
    p_img: [i32; 3],
    w: i32,
    h: i32,
    cfg: &crate::spcc::SpccCfg,
) -> LRes<(String, bool, [f64; 3], i32, i32, f64)> {
    let data = std::fs::read(&cfg.catalog_path)
        .map_err(|e| format!("读星表包 {} 失败: {}", cfg.catalog_path, e))?;
    let (cone, _release, _crc) = crate::spcc::cone_from_pack(
        &data, cfg.hint_ra, cfg.hint_dec, cfg.radius_deg, 25000,
    )?;
    let mp = (w as f64) * (h as f64) / 1e6;
    let f = ((mp / 12.0).sqrt().ceil() as i32).clamp(1, 4);
    let (dw, dh) = (w / f, h / f);
    let mut planes: [Vec<f32>; 3] =
        [vec![0f32; (dw * dh) as usize], vec![0f32; (dw * dh) as usize], vec![0f32; (dw * dh) as usize]];
    for c in 0..3 {
        for y0 in (0..h).step_by(256) {
            let rows = 256.min(h - y0);
            let band = posts::band_f(store, p_img[c], w, y0, rows)?;
            for yy in 0..rows {
                let y = y0 + yy;
                if y % f != 0 || y / f >= dh {
                    continue;
                }
                for x in (0..w).step_by(f as usize) {
                    if x / f < dw {
                        planes[c][((y / f) * dw + x / f) as usize] = band[(yy * w + x) as usize];
                    }
                }
            }
        }
    }
    let refs: [&[f32]; 3] = [&planes[0], &planes[1], &planes[2]];
    // 引擎 float 平面: lin16 = v*4096, 饱和 v = 65535/4096 ≈ 16。
    // 旧值 1.0 把饱和门错放在 v>=0.98, 亮核场 (M42) 检测星被
    // 饱和过滤大批剔除致解算失败转近似回退 (ds2 平面实测:
    // fs=1 过滤 416 点失败靠 raw 重试, fs=16 直接解算)。
    if let Some((wcs, res)) = crate::spcc::calibrate_image(&refs, dw, dh, &cone, cfg, 16.0) {
        return Ok((res.label.to_string(), true, res.gains, res.n_stars as i32,
                   wcs.inliers as i32, wcs.resid_med_px));
    }
    // 回退: 近似星色 (标注非 SPCC)
    let n = (dw * dh) as usize;
    let lum: Vec<f32> = (0..n).map(|i| planes[0][i] + planes[1][i] + planes[2][i]).collect();
    let det_res = crate::detector::detect(&lum, dw, dh, crate::detector::DEFAULT_THRESHOLD_COEFF);
    let det: Vec<(f64, f64)> = det_res.stars.iter().map(|s| (s.x as f64, s.y as f64)).collect();
    match crate::spcc::approx_starcolor(&refs, dw, dh, &det, 16.0) {
        Some(res) => Ok((res.label.to_string(), false, res.gains, res.n_stars as i32, 0, f64::NAN)),
        None => Err("SPCC 无解且近似回退检测星不足".into()),
    }
}

/// 16 位线性导出快照 + 末端调性/色度降噪 (原样抽出, 数值零影响)。
#[allow(clippy::too_many_arguments)]
fn tone_phase(
    p_silhouette: i32,
    p_fg_sky: i32,
    store: &mut BandStore,
    p_img: [i32; 3],
    opt: &LinOptions,
    prog: &mut Prog,
    n: i32,
    w: i32,
    h: i32,
    r: &mut LinResult,
    t_export: &mut f64,
    t_tone: &mut f64,
) -> LRes<i32> {
    if opt.export_float {
        let t_snap = std::time::Instant::now();
        let lin16 = snapshot16_s(store, p_img, w, h)?;
        *t_export += t_snap.elapsed().as_secs_f64();
        r.lin16_planes = lin16;
    }
    if opt.export_fits32 {
        let t_snap = std::time::Instant::now();
        r.lin32_planes = snapshot32_s(store, p_img, w, h)?;
        *t_export += t_snap.elapsed().as_secs_f64();
    }

    // v68.32 SPCC: 调性前在线性栈上标定 (opt-in)。平面物化封顶
    // ~12MP (超限整数倍降采样, 增益是全局量不受影响; 解算尺度
    // 随之缩放由 solver 自洽)。失败/无解回退近似星色并标注。
    r.spcc_requested = opt.spcc_requested || opt.spcc.is_some() || opt.spcc_unavailable.is_some();
    // SPCC 增益 env RAII (残留审计第2项): 解算成功 set_var 后由
    // 守卫在函数退出 (含 tone 取消/panic unwind) 时 remove,
    // 不残留增益串到同进程下一趟。
    struct SpccGainEnvGuard;
    impl Drop for SpccGainEnvGuard {
        fn drop(&mut self) {
            std::env::remove_var("SF_SPCC_GAIN_R");
            std::env::remove_var("SF_SPCC_GAIN_B");
        }
    }
    let mut _spcc_gain_guard: Option<SpccGainEnvGuard> = None;
    if let Some(why) = &opt.spcc_unavailable {
        r.spcc_label = format!("spcc-failed: {}", why);
        r.spcc_unavailable_reason = opt.spcc_unavailable_reason.clone();
    } else if r.rendered_input && opt.spcc.is_some() {
        r.spcc_label = "spcc-failed: 已成像输入 (JPG/PNG) 不做 SPCC 星色校准".to_string();
        r.spcc_unavailable_reason = "rendered_input".to_string();
    } else if !r.rendered_input {
        if let Some(cfg) = &opt.spcc {
            match spcc_calibrate_tone(store, p_img, w, h, cfg) {
                Ok((label, solved, gains, n_stars, inliers, resid)) => {
                    r.spcc_label = label;
                    r.spcc_solved = solved;
                    r.spcc_gains = gains;
                    r.spcc_n_stars = n_stars;
                    r.spcc_inliers = inliers;
                    r.spcc_resid_med_px = resid;
                    if !solved {
                        r.spcc_unavailable_reason = "solve_failed".to_string();
                    }
                    std::env::set_var("SF_SPCC_GAIN_R", format!("{:.6}", gains[0]));
                    std::env::set_var("SF_SPCC_GAIN_B", format!("{:.6}", gains[2]));
                    _spcc_gain_guard = Some(SpccGainEnvGuard);
                }
                Err(e) => {
                    r.spcc_unavailable_reason = if e.contains("星表包") {
                        "catalog_unavailable".to_string()
                    } else {
                        "solve_failed".to_string()
                    };
                    r.spcc_label = format!("spcc-failed: {}", e);
                }
            }
        }
    }
    report(prog, n, n, "正在做最终调色…");
    let p_argb = store.alloc(U32)?;
    let t_to = std::time::Instant::now();
    let disp16 = if opt.export_float {
        Some([store.alloc(U16)?, store.alloc(U16)?, store.alloc(U16)?])
    } else {
        None
    };
    if r.rendered_input {
        posts::encode_srgb_s(store, p_img, p_argb, w, h, disp16, p_silhouette)?;
        if p_silhouette >= 0 {
            store.free_plane(p_silhouette);
        }
        if let Some(d) = disp16 {
            r.disp16_planes = d;
        }
    } else {
        let p_fg_tone = p_fg_sky;
        posts::tone_map16_k(store, p_img, p_argb, w, h, opt.enhance_mode, par_threads(opt), disp16, r.sky_keep, p_fg_tone, p_silhouette, r.hdr_effective)?;
        // 增益 env 由 _spcc_gain_guard 在函数退出时 remove (含取消/panic)。
        if std::env::var("SF_NO_CHROMA_SMOOTH").is_err() {
            posts::chroma_smooth_s(store, p_argb, w, h)?;
        }
        // 紫色修复②: 成品域近黑去紫 (默认开, SF_PURPLE_TONE=0 关)。
        if purple_enabled("SF_PURPLE_TONE") {
            posts::defringe_argb_s(store, p_argb, w, h)?;
        }
        // v68.42 M45 线②: 亮星紫晕 exc 上限 (成品域, chroma 平滑
        // 与 defringe 之后、disp16 同步之前; SF_TONE_PURPLE_CAP
        // 默认 8, <=0 关回旧锚。见 posts::purple_cap_pixel)。
        posts::purple_cap_argb_s(store, p_argb, w, h)?;
        // R42: 关闭默认按剪影压暗成黑雾 (posts::silhouette_ground_s 会把亮度压至 0.22x 并去色,
        // 是山脊上方“莫名黑雾”与垂直黑块的直接来源)。累积阶段的冻结功能完全保留;
        // 若需复现旧紫色修复实验, 可显式设环境变量 SF_PURPLE_GROUND=1。
        if p_silhouette >= 0 {
            if std::env::var("SF_PURPLE_GROUND").map(|v| v == "1").unwrap_or(false) {
                posts::silhouette_ground_s(store, p_argb, p_silhouette, w, h)?;
            }
            store.free_plane(p_silhouette);
        }
        if let Some(d) = disp16 {
            posts::apply_chroma16(store, p_argb, d, w, h)?;
            r.disp16_planes = d;
        }
    }
    // AI 双开串联 (默认双关): tone 后 argb 显示域 A 序施加
    // (nox 分离 -> 降噪只施 starless -> 缩星只施星层 -> 重合成);
    // disp16 导出时口径分叉, 两阶段明示冲突不施加。任一阶段
    // 失败只降级该阶段 (mi li 材料缺失时缩星照常)。
    r.ai_chain_diag = format!("order=nox>denoise_starless>shrink_stars>recompose denoise_eff=0 shrink_eff=0 base=starless agg={} denoise_changed=0.000% shrink_changed=0.000% total_changed=0.000% changed_def=luma299_587_114_gt1dn_per_pixel any_changed=0.000% r_changed=0.000% g_changed=0.000% b_changed=0.000% rgb_signed_mean_dn=0.000/0.000/0.000 channel_def=any_rgb_gt1dn_per_pixel_total",
        if opt.ai_denoise_aggregation == "per_channel" { "per_channel" } else { "global_scalar" });
    if opt.star_shrink_nox || opt.ai_denoise {
        r.star_shrink_requested = opt.star_shrink_nox;
        r.ai_denoise_requested = opt.ai_denoise;
        if disp16.is_some() {
            if opt.star_shrink_nox { r.star_shrink_reason = "conflict_disp16".to_string(); }
            if opt.ai_denoise { r.ai_denoise_reason = "conflict_disp16".to_string(); }
            r.ai_chain_diag = format!("order=nox>denoise_starless>shrink_stars>recompose denoise_eff=0 shrink_eff=0 base=starless agg={} denoise_changed=0.000% shrink_changed=0.000% total_changed=0.000% changed_def=luma299_587_114_gt1dn_per_pixel any_changed=0.000% r_changed=0.000% g_changed=0.000% b_changed=0.000% rgb_signed_mean_dn=0.000/0.000/0.000 channel_def=any_rgb_gt1dn_per_pixel_total",
                if opt.ai_denoise_aggregation == "per_channel" { "per_channel" } else { "global_scalar" });
        } else {
            let (d, dd, chain) = posts::ai_chain_argb(
                store, p_argb, w, h,
                opt.star_shrink_nox, opt.ai_denoise,
                opt.star_shrink_starless_file.as_deref(),
                opt.ai_denoise_denoised_file.as_deref(),
                opt.ai_denoise_sigma,
                opt.ai_denoise_sigma_raw,
                opt.ai_denoise_sigma_cap_hit,
                &opt.ai_denoise_provider_reason,
                &opt.ai_denoise_aggregation)?;
            r.ai_chain_diag = chain;
            if opt.ai_denoise {
                r.ai_denoise_effective = dd.effective;
                r.ai_denoise_reason = dd.reason.clone();
                r.ai_denoise_diag = dd.to_diag_string();
            }
            if opt.star_shrink_nox {
                r.star_shrink_effective = d.effective;
                r.star_shrink_reason = d.reason.clone();
                r.star_shrink_diag = d.to_diag_string();
                let sha8: String = opt.star_shrink_model_sha256.chars().take(8).collect();
                r.star_shrink_diag = format!(
                    "{} provider={} pack_version={} model_sha256={} input_domain=display_rgb_0_1 tiles={} infer_wall_ms={}",
                    r.star_shrink_diag,
                    if r.star_shrink_effective { "nox_fp16" } else { "none" },
                    if opt.star_shrink_pack_version.is_empty() { "na" } else { &opt.star_shrink_pack_version },
                    if sha8.is_empty() { "na".to_string() } else { sha8 },
                    opt.star_shrink_tiles, opt.star_shrink_infer_wall_ms);
                if !r.star_shrink_effective
                    && r.star_shrink_reason == "no_starless"
                    && !opt.star_shrink_provider_reason.is_empty()
                {
                    r.star_shrink_reason = opt.star_shrink_provider_reason.clone();
                }
            }
        }
    }
    // S1 超峰实验档 (默认关): 与 AI 双开关独立; disp16 冲突
    // 明示不施加; 无 starless 文件 eff0 no_model_pack。
    if opt.star_shrink_s1exceed {
        r.s1exceed_requested = true;
        let provider = if opt.s1exceed_provider.is_empty() {
            "none".to_string()
        } else { opt.s1exceed_provider.clone() };
        if disp16.is_some() {
            r.s1exceed_reason = "conflict_disp16".to_string();
            r.s1exceed_diag = format!("{} provider={} tile=512 overlap=64 power=1.45",
                posts::S1ExceedDiag::default().to_diag_string(), provider);
        } else {
            let d = posts::s1_exceed_argb(store, p_argb, w, h,
                opt.star_shrink_starless_file.as_deref())?;
            r.s1exceed_effective = d.effective;
            r.s1exceed_reason = d.reason.clone();
            r.s1exceed_diag = format!("{} provider={} tile=512 overlap=64 power=1.45",
                d.to_diag_string(), provider);
        }
    }
    *t_tone += t_to.elapsed().as_secs_f64();
    Ok(p_argb)
}

/// 线性域末端清理: 尖峰第二遍 → 彩点抑制 → 星点圆化 (原样抽出, 数值零影响)。
#[allow(clippy::too_many_arguments)]
fn linear_cleanup_phase(
    store: &mut BandStore,
    opt: &LinOptions,
    prog: &mut Prog,
    p_img: [i32; 3],
    p_protect: i32,
    n: i32,
    w: i32,
    h: i32,
    r: &mut LinResult,
    t_spike: &mut f64,
) -> LRes<()> {
    // 修复 #2: 最终线性堆栈的孤立尖峰第二遍清理 (快照/调性之前)
    if opt.spike_clean && std::env::var("SF_NO_SPIKE").is_err() {
        let t_sp = std::time::Instant::now();
        report(prog, n, n, "正在做降噪清理…");
        r.spike_cleaned = posts::clean_spikes_s(store, p_img, p_protect, w, h)?;
        *t_spike += t_sp.elapsed().as_secs_f64();
    }
    Ok(())
}

/// 归一化排除圆 → 全分辨率圆盘; 宽高比与预览不符 (方向不一致) 时返回空。
pub fn exclude_discs_abs(norm: &[(f32, f32, f32)], preview_aspect: f32, w: i32, h: i32) -> Vec<(f32, f32, f32)> {
    if norm.is_empty() || w <= 0 || h <= 0 {
        return Vec::new();
    }
    let a = w as f32 / h as f32;
    if preview_aspect > 0.0 && ((a - preview_aspect) / preview_aspect).abs() > 0.03 {
        return Vec::new();
    }
    norm.iter()
        .filter(|d| d.2 > 0.0 && d.0 >= 0.0 && d.0 <= 1.0 && d.1 >= 0.0 && d.1 <= 1.0)
        .map(|d| (d.0 * w as f32, d.1 * h as f32, d.2 * w as f32))
        .collect()
}

/// 单帧检测 (并行/串行共用, 保证两路径逐项一致):
/// hires 时在半分线性 det_gray 上检测+精修 (形状/饱和/分峰过滤,
/// 动态 MAX_AREA), 质量测量仍用 gamma gray + 线性测光平面;
/// 否则旧路径逐式不变 (gamma 代理检测+精修)。
fn detect_proxy_frame(
    proxy: &mut Proxy,
    refine: bool,
) -> (crate::detector::DetectionResult, Vec<Star>, FrameQuality) {
    let linear_gray = proxy.linear_gray.take();
    let linear_sat = proxy.linear_saturated.take();
    let q_cells = std::mem::take(&mut proxy.cells);
    if let Some(det_gray) = proxy.det_gray.take() {
        let cfg = crate::detector::DetectCfg {
            shape: detect_shape_enabled(),
            max_area: crate::detector::dynamic_max_area(proxy.pw, proxy.ph),
        };
        let det = crate::detector::detect_masked_cfg(
            &det_gray, proxy.pw, proxy.ph, DEFAULT_THRESHOLD_COEFF,
            Some(&proxy.valid_mask), linear_sat.as_deref(), cfg,
        );
        let fq = quality::measure_masked(
            &proxy.gray, linear_gray.as_deref(), linear_sat.as_deref(),
            proxy.pw, proxy.ph, q_cells, &det.stars, det.sigma_robust,
            Some(&proxy.valid_mask),
        );
        let stars = if refine {
            let sig = if fq.fwhm > 0.5 { (fq.fwhm / 2.355).clamp(0.6, 4.0) } else { 1.1 };
            let refined = crate::detector::refine_stars_masked_excl(
                &det_gray, proxy.pw, proxy.ph, &det.stars, sig,
                &proxy.valid_mask, linear_sat.as_deref(),
            );
            scale_stars(&refined, proxy.kx, proxy.ky)
        } else {
            scale_stars(&det.stars, proxy.kx, proxy.ky)
        };
        (det, stars, fq)
    } else {
        let det = crate::detector::detect_masked(&proxy.gray, proxy.pw, proxy.ph, DEFAULT_THRESHOLD_COEFF, Some(&proxy.valid_mask));
        let fq = quality::measure_masked(&proxy.gray, linear_gray.as_deref(), linear_sat.as_deref(), proxy.pw, proxy.ph, q_cells, &det.stars, det.sigma_robust, Some(&proxy.valid_mask));
        let stars = if refine {
            let sig = if fq.fwhm > 0.5 { (fq.fwhm / 2.355).clamp(0.6, 4.0) } else { 1.1 };
            let refined = crate::detector::refine_stars_masked(&proxy.gray, proxy.pw, proxy.ph, &det.stars, sig, &proxy.valid_mask);
            scale_stars(&refined, proxy.kx, proxy.ky)
        } else {
            scale_stars(&det.stars, proxy.kx, proxy.ky)
        };
        (det, stars, fq)
    }
}

fn stack_aligned_inner(
    src: &mut dyn LinearSource,
    opt: &LinOptions,
    prog: &mut Prog,
    landscape: bool,
    store: &mut BandStore,
    r: &mut LinResult,
    sum: &mut String,
) -> LRes<()> {
    // v3.1.4-diag 分阶段计时: 全部为只读 Instant 打点, 不进计算路径。
    let t_start = std::time::Instant::now();
    let mut t_decode = 0f64;
    let mut t_detect = 0f64;
    let n = src.count();
    let (w, h) = (src.width(), src.height());
    // v68.45 drizzle 输出网格 (关时 = 原生)。检测/对齐/计划原生,
    // 累积及之后全部网格几何。
    let drizzle_cfg = DrizzleCfg::from_opt(opt);
    let (gw, gh) = drizzle_cfg.map(|c| c.grid_dims(w, h)).unwrap_or((w, h));
    // ---- 检测相位 ----
    // v3.1.4: 逐帧低频色度面 (与 infos 同序), 规划完成后生成校正格
    let mut surfaces: Vec<Option<[Vec<f32>; 2]>> = Vec::new();
    let mut grid_geom = (0i32, 0i32, 0.0f64);
    let mut all_stars: Vec<Vec<Star>> = Vec::new();
    let mut align_stars_list: Vec<Vec<Star>> = Vec::new();
    let mut infos: Vec<FrameInfo> = Vec::new();
    let mut ref_expo = 1.0f64;
    let mut model: Option<Model> = None;
    let mut band_r = vec![0f32; (BAND_DET * w) as usize];
    let mut band_g = vec![0f32; (BAND_DET * w) as usize];
    let mut band_b = vec![0f32; (BAND_DET * w) as usize];
    // 审计 Phase2-1: 线性高分检测 (默认开, SF_DETECT_LINEAR_HIRES=0 回退)。
    // hires 代理像素更大, 检测段 worker 按总代理像素 ≤18MP 封顶
    // (M45 半分 4.5MP -> ≤4 worker), 只影响并发不影响产物,
    // 保持串行/并行逐字节一致门。
    let det_hires = detect_hires_enabled();
    let (det_pw, det_ph) = proxy_dims(w, h, det_hires);
    let det_np = ((det_pw as i64) * (det_ph as i64)).max(1) as usize;
    let det_threads = if par_threads(opt) > 1 {
        let t = par_threads_decode(opt);
        if det_hires { t.min((18_000_000usize / det_np).max(1)) } else { t }
    } else { 1 };
    let (mut det_rej_shape, mut det_rej_sat, mut det_split) = (0i32, 0i32, 0i32);
    let (mut det_stars_min, mut det_stars_max) = (i32::MAX, 0i32);
    // v3.1.5: 逐帧并行检测的启用条件 (地面降噪累加与检测同带
    // 交织, 该模式保持串行; 帧源须可 fork)。
    let use_par_det = det_threads > 1 && src.fork().is_some(); // v68.33 地面时序通路不再与检测交织
    // calib P1: 检测/对齐相位不减 subtract (只除平场), 主帧图样
    // 噪声不注入星表; 累积相位切回全校准。fork 共享同一校准
    // 对象原子开关, 并行检测 worker 一致。无校准时无操作。
    src.set_calib_detect(true);
    if use_par_det {
        // v3.1.5 逐帧并行检测: 每帧解码/代理/检测互相独立, worker
        // 各持 fork 帧源; fp 累加为饱和整数加 (可交换可结合) 走共
        // 享原子数组, 结果与执行顺序无关; infos/星表/模型估计在
        // 帧序串行提交段完成, 与串行路径逐项一致。计时按 §26 格
        // 式不变: 解码/检测为并行段墙钟按两子项 CPU 总耗时占比
        // 分摊 (串行口径下两者本就近似墙钟)。
        struct DetSlot {
            surface: Option<[Vec<f32>; 2]>,
            stars: Vec<Star>,
            level: i32,
            rej_shape: i32,
            rej_sat: i32,
            split_added: i32,
            expo: f64,
            geom: (i32, i32, f64),
            raw: bool,
            dec: f64,
            det: f64,
            q: FrameQuality,
        }
        let slots: Vec<std::sync::Mutex<Option<DetSlot>>> =
            (0..n).map(|_| std::sync::Mutex::new(None)).collect();
        let slots_ref = &slots;
        let job = |i: usize, s: &mut dyn LinearSource| -> LRes<f64> {
            let idx = i as i32;
            let t_bf = std::time::Instant::now();
            s.begin_frame(idx)?;
            let dec = t_bf.elapsed().as_secs_f64();
            let t_det = std::time::Instant::now();
            let mut pb = ProxyBuilder::new_det(w, h, opt.exposure_match || opt.hdr_bracket, det_hires);
            let mut band_r = vec![0f32; (BAND_DET * w) as usize];
            let mut band_g = vec![0f32; (BAND_DET * w) as usize];
            let mut band_b = vec![0f32; (BAND_DET * w) as usize];
            let mut band_valid = vec![0u8; (BAND_DET * w) as usize];
            let det_res = (|| -> LRes<()> {
                for y0 in (0..h).step_by(BAND_DET as usize) {
                    crate::progress::check();
                    let y1 = (y0 + BAND_DET).min(h);
                    let rows = y1 - y0;
                    let bn = (rows * w) as usize;
                    s.read_band_with_mask(y0, y1, &mut band_r[..bn], &mut band_g[..bn], &mut band_b[..bn], &mut band_valid[..bn])?;
                    pb.add_band_masked(&band_r[..bn], &band_g[..bn], &band_b[..bn], Some(&band_valid[..bn]), y0, y1);
                }
                Ok(())
            })();
            s.end_frame();
            det_res?;
            let mut proxy = pb.finish();
            let surface = proxy.chroma.take();
            let geom = (proxy.cgw, proxy.cgh, proxy.ccell);
            let expo = proxy.expo;
            let (det, stars, fq) = detect_proxy_frame(&mut proxy, opt.refine_centroid);
            let det_secs = t_det.elapsed().as_secs_f64();
            *slots_ref[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(DetSlot {
                surface,
                stars,
                level: det.level,
                rej_shape: det.rejected_shape,
                rej_sat: det.rejected_sat,
                split_added: det.split_added,
                expo,
                geom,
                raw: s.is_raw(idx),
                dec,
                det: det_secs,
                q: fq,
            });
            crate::progress::tick();
            Ok(0.0)
        };
        report(prog, 0, n, "正在检测星点…");
        crate::progress::begin(n as usize);
        let t_par = std::time::Instant::now();
        let par_res = par_for_each_src(n as usize, det_threads, &*src, &job);
        let wall = t_par.elapsed().as_secs_f64();
        // 串行口径的错误优先序: 第一帧星数不足先于后续帧错误
        if let Some(slot) = slots[0].lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if slot.stars.len() < 20 {
                return Err(format!(
                    "第一张照片只检测到 {} 颗星, 无法对齐。请确认选入的是同一组星空照片。",
                    slot.stars.len()
                ));
            }
        }
        par_res?;
        let mut dec_sum = 0f64;
        let mut det_sum = 0f64;
        for i in 0..n {
            let slot = slots[i as usize]
                .lock().unwrap_or_else(|e| e.into_inner())
                .take()
                .ok_or_else(|| format!("检测槽缺失（第 {} 帧）", i + 1))?;
            dec_sum += slot.dec;
            det_sum += slot.det;
            det_rej_shape += slot.rej_shape;
            det_rej_sat += slot.rej_sat;
            det_split += slot.split_added;
            det_stars_min = det_stars_min.min(slot.stars.len() as i32);
            det_stars_max = det_stars_max.max(slot.stars.len() as i32);
            surfaces.push(slot.surface);
            if i == 0 {
                grid_geom = slot.geom;
                ref_expo = slot.expo;
            }
            let stars = slot.stars;
            let mut fi = FrameInfo::new(i);
            fi.star_count = stars.len() as i32;
            fi.level = slot.level;
            fi.raw = slot.raw;
            fi.quality = slot.q;
            infos.push(fi);
            if i == 0 && landscape {
                model = Some(skymask::estimate(&model_stars(&stars), w, h));
            }
            // 参考帧同样过滤 (旧 i==0 直推原表, 地面亮灯挤占最亮配对槽;
            // 多帧时后文 union 模型会再统一过滤一遍, 此处保证单帧/union
            // 过滤不足 20 星时参考帧也不裸奔)。
            let as_ = if landscape {
                sky_filtered_or(&stars, model.as_ref().unwrap())
            } else {
                stars.clone()
            };
            align_stars_list.push(as_);
            all_stars.push(stars);
        }
        let tot = dec_sum + det_sum;
        if tot > 0.0 {
            t_decode = wall * dec_sum / tot;
            t_detect = wall * det_sum / tot;
        }
    } else {
    for i in 0..n {
        if i > 0 {
            report(prog, i, n, &format!("正在检测第 {} / {} 张星点…", i + 1, n));
        }
        let t_bf = std::time::Instant::now();
        src.begin_frame(i)?;
        t_decode += t_bf.elapsed().as_secs_f64();
        let t_det = std::time::Instant::now();
        let mut pb = ProxyBuilder::new_det(w, h, opt.exposure_match || opt.hdr_bracket, det_hires);
        let mut band_valid = vec![0u8; band_r.len()];
        let det_res = (|| -> LRes<()> {
            for y0 in (0..h).step_by(BAND_DET as usize) {
                let y1 = (y0 + BAND_DET).min(h);
                let rows = y1 - y0;
                let bn = (rows * w) as usize;
                src.read_band_with_mask(y0, y1, &mut band_r[..bn], &mut band_g[..bn], &mut band_b[..bn], &mut band_valid[..bn])?;
                pb.add_band_masked(&band_r[..bn], &band_g[..bn], &band_b[..bn], Some(&band_valid[..bn]), y0, y1);
            }
            Ok(())
        })();
        src.end_frame();
        det_res?;
        let mut proxy = pb.finish();
        surfaces.push(proxy.chroma.take());
        if i == 0 {
            grid_geom = (proxy.cgw, proxy.cgh, proxy.ccell);
            ref_expo = proxy.expo;
        }
        let (det, stars, fq) = detect_proxy_frame(&mut proxy, opt.refine_centroid);
        det_rej_shape += det.rejected_shape;
        det_rej_sat += det.rejected_sat;
        det_split += det.split_added;
        det_stars_min = det_stars_min.min(stars.len() as i32);
        det_stars_max = det_stars_max.max(stars.len() as i32);
        let mut fi = FrameInfo::new(i);
        fi.star_count = stars.len() as i32;
        fi.level = det.level;
        fi.raw = src.is_raw(i);
        fi.quality = fq;
        infos.push(fi);
        if i == 0 {
            if stars.len() < 20 {
                return Err(format!(
                    "第一张照片只检测到 {} 颗星, 无法对齐。请确认选入的是同一组星空照片。",
                    stars.len()
                ));
            }
            if landscape {
                model = Some(skymask::estimate(&model_stars(&stars), w, h));
            }
            align_stars_list.push(if landscape {
                sky_filtered_or(&stars, model.as_ref().unwrap())
            } else {
                stars.clone()
            });
        } else {
            let as_ = if landscape {
                sky_filtered_or(&stars, model.as_ref().unwrap())
            } else {
                stars.clone()
            };
            align_stars_list.push(as_);
        }
        all_stars.push(stars);
        t_detect += t_det.elapsed().as_secs_f64();
    }
    }
    src.set_calib_detect(false);
    if landscape && all_stars.len() > 1 {
        // 蒙版改用多帧星表并集估计: 单帧星少时地平线/洪泛屏障都不可靠
        // (2026-12-14 真实地景序列: 参考帧 107 星, 中位地平线估到画面 42%,
        // 真实 77%)。帧间星点位移远小于蒙版格子, 并集只增密度不改几何;
        // 取前 12 帧限制长序列位移涂抹。对齐星表过滤对参考帧同样施加,
        // 消除原先参考帧不过滤、其余帧过滤的不对称。
        // 每帧只取最亮 300 颗进模型估计 (见 model_stars: 弱假检
        // 会把地平线推到画面底部)。
        let union: Vec<Star> = all_stars
            .iter()
            .take(12)
            .flat_map(|s| model_stars(s))
            .collect();
        model = Some(skymask::estimate(&union, w, h));
        for (i, stars) in all_stars.iter().enumerate() {
            // union 过滤不足 20 星时保留上一轮 (参考帧模型) 的过滤结果, 不回退原表。
            let f = filter_sky_stars(stars, model.as_ref().unwrap(), 30.0);
            if f.len() >= 20 {
                align_stars_list[i] = f;
            }
        }
    }
    let mut cross_format_disparate = false;
    {
        // 检测选档跨帧不一致时统一对齐星表: 逐帧独立选档会在星数门槛附近
        // 分裂 (2026-12-14 真实地景序列: 8 帧 level1 星数 102–117, 2 帧
        // level1 仅 98/99 颗降 level2 星数 403/413; 参考帧为 level2 时
        // 其余帧全部对齐失败)。档位不一致时把每帧对齐星表截到最亮的
        // K 颗 (K = 各帧星数 25 分位), 使各帧星表同为亮星集合;
        // 蒙版/门控仍用全量星表。档位一致时不做任何改变。
        let levels: Vec<i32> = infos.iter().map(|f| f.level).collect();
        // 跨格式星集口径 (第二梯队残留归因): RAW 线性检测星数与机内 JPG
        // 已成像检测星数可差一个量级 (Farm Drill 实测 RAW 180 颗 vs 机内
        // JPG 2207 颗)。曾试把对齐星表截到同为最亮 K 颗, 实测两侧最亮
        // 集合重叠仅约三成 (JPG 伽马提亮使暗星排名整体前移), 全星表
        // 校验命中率被截断本身压垮, 故不截断; 跨格式对齐改由 aligner
        // 的径向畸变差种子兜底 (机内 JPG 畸变校正 vs RAW 未校正的
        // 几何口径差才是三角形匹配失败的根因)。此处只在 summary 注明。
        let align_counts: Vec<usize> = align_stars_list.iter().map(|l| l.len()).collect();
        let raw_flags: Vec<bool> = infos.iter().map(|f| f.raw).collect();
        cross_format_disparate = cross_format_align_cap(&raw_flags, &align_counts).is_some();
        if cross_format_disparate {
            sum.push_str(&format!(
                "跨格式星集口径: RAW/JPG 检测星数 {}–{} 颗相差悬殊, 对齐走径向畸变差种子兜底 (不截断星表)\n",
                align_counts.iter().min().copied().unwrap_or(0),
                align_counts.iter().max().copied().unwrap_or(0)
            ));
        }
        if levels.iter().max() != levels.iter().min() {
            // 星点 <20 的帧 (如包围长曝帧弥散饱和零检出) 不参与
            // cap 计算: 否则 0 星帧把全体对齐星表截到 20 颗地板,
            // 本可对齐的同曝光/短曝帧也被饿死 (半合成包围实测
            // valid 2/9, EV+2 三帧 0 星拖垮其余六帧)。
            let mut counts: Vec<usize> = infos.iter()
                .map(|f| f.star_count.max(0) as usize)
                .filter(|&c| c >= 20).collect();
            if counts.len() < 2 {
                counts = infos.iter().map(|f| f.star_count.max(0) as usize).collect();
            }
            counts.sort_unstable();
            let cap = counts[(counts.len() - 1) / 4].max(20);
            for list in align_stars_list.iter_mut() {
                if list.len() > cap {
                    list.sort_by(|a, b| b.peak.total_cmp(&a.peak));
                    list.truncate(cap);
                }
            }
        }
    }
    let p_fp_flag = -1i32;
    let ref_stars = all_stars[0].clone();
    let ref_align = align_stars_list[0].clone();
    r.ref_star_count = ref_stars.len() as i32;
    r.ref_level = infos[0].level;
    sum.push_str(&format!("参考帧星点: {} 颗\n", ref_stars.len()));
    // 检测路径明示 (不静默): 路径/代理尺寸/星数范围/过滤计数。
    r.detect_path = if det_hires { "linear-hires".into() } else { "gamma-proxy".into() };
    r.detect_pw = det_pw;
    r.detect_ph = det_ph;
    r.detect_stars_min = if det_stars_min == i32::MAX { 0 } else { det_stars_min };
    r.detect_stars_max = det_stars_max;
    r.detect_rejected_shape = det_rej_shape;
    r.detect_rejected_sat = det_rej_sat;
    r.detect_split_added = det_split;
    if det_hires {
        sum.push_str(&format!(
            "星点检测: 线性高分代理 {}×{} (半分线性域, 形状/饱和/分峰过滤{}, 动态MAX_AREA={}), 星数/帧 {}–{}, 形状剔除 {}, 饱和剔除 {}, 分峰净增 {}\n",
            det_pw, det_ph,
            if detect_shape_enabled() { "开" } else { "关(SF_DETECT_SHAPE=0)" },
            crate::detector::dynamic_max_area(det_pw, det_ph),
            r.detect_stars_min, det_stars_max, det_rej_shape, det_rej_sat, det_split
        ));
    } else {
        sum.push_str(&format!(
            "星点检测: 旧 gamma 代理 {}×{} (SF_DETECT_LINEAR_HIRES=0), 星数/帧 {}–{}\n",
            det_pw, det_ph, r.detect_stars_min, det_stars_max
        ));
    }
    if landscape {
        let m = model.as_ref().unwrap();
        sum.push_str(if m.all_sky {
            "场景: 未检测到明显地平线, 按纯天空处理\n"
        } else {
            "场景: 已检测到地平线, 地面将冻结\n"
        });
    }

    // ---- 帧质量评估 (默认只读报告; 剔帧/加权/背景归一化各自开关) ----
    let mut qplan = {
        let quals: Vec<FrameQuality> = infos.iter().map(|f| f.quality.clone()).collect();
        let mut sky_cells: Vec<bool> = Vec::with_capacity((quality::QG_X * quality::QG_Y) as usize);
        for gy in 0..quality::QG_Y {
            for gx in 0..quality::QG_X {
                let cx = ((gx as f32) + 0.5) * (w as f32) / (quality::QG_X as f32);
                let cy_bottom = ((gy + 1) as f32) * (h as f32) / (quality::QG_Y as f32);
                sky_cells.push(match &model {
                    Some(m) => m.is_sky_star(cx, cy_bottom, -20.0),
                    None => true,
                });
            }
        }
        // 代理 px -> 全分辨率 px (hires 时代理更大, 旧硬编码 2048 会报错 FWHM)
        let fwhm_scale = (w as f64 / det_pw.max(1) as f64) as f32;
        let qo = QOptions {
            reject: opt.quality_reject,
            weight: opt.quality_weight,
            normalize: opt.normalize_bg,
            exposure_match: opt.exposure_match || opt.hdr_bracket,
            hdr: opt.hdr_bracket,
            frame_ev: &opt.frame_ev,
        };
        quality::plan(&quals, &sky_cells, &qo, fwhm_scale, &|i| frame_name(i, opt))
    };
    sum.push_str(&qplan.note);
    // 筛片评分: 融合前明示; apply 时降权×0.5/硬坏排除 (保底保留 3 帧),
    // 默认 apply=false 不自动删帧。撤销名单在此生效并记 diag。
    {
        let quals: Vec<FrameQuality> = infos.iter().map(|f| f.quality.clone()).collect();
        let so = quality::ScreenOptions {
            enabled: opt.screen,
            apply: opt.screen_apply,
            // 流星地景 (mode3) 筛片按地景口径: 地面渐变不是坏帧
            landscape: landscape || opt.mode == MODE_METEOR,
            hdr: opt.hdr_bracket,
            downweight_score: opt.screen_downweight_score,
            exclude_score: opt.screen_exclude_score,
            protect: opt.screen_protect.clone(),
            manual_exclude: opt.screen_exclude.clone(),
            undo: opt.screen_undo.clone(),
        };
        // history 臂: 基线 >0 且筛片开时双线判定; 三元组恒记,
        // 非法/无基线/筛片关分别明示, 不静默忽略 spec 请求。
        r.screen_history_requested = opt.screen_history_score > 0.0 || opt.screen_history_invalid;
        r.screen_history_score = opt.screen_history_score;
        r.screen_history_effective = opt.screen && opt.screen_history_score > 0.0
            && opt.screen_history_score.is_finite();
        r.screen_history_reason = if opt.screen_history_invalid {
            "invalid_history_score".to_string()
        } else if opt.screen_history_score <= 0.0 {
            "no_history_baseline".to_string()
        } else if !opt.screen {
            "screen_off".to_string()
        } else {
            String::new()
        };
        let sp = if r.screen_history_effective {
            quality::screen_dual(&quals, &so, opt.screen_history_score)
        } else {
            quality::screen(&quals, &so)
        };
        if opt.screen {
            sum.push_str(&sp.note);
            for (i, sc) in sp.scores.iter().enumerate() {
                if sc.action != quality::ScreenAction::Keep {
                    let fq = &infos[i].quality;
                    sum.push_str(&format!("  · {}: {} ({}) 总分 {:.3} [星{} fwhm{:.2} noise{:.4} bg{:.5} spread{:.2} elong{:.2} flux{:.3}]\n",
                        frame_name(i as i32, opt), sc.action.label(), sc.reason.label(), sc.total,
                        fq.stars, fq.fwhm, fq.noise, fq.bg_median, fq.bg_spread, fq.elong, fq.star_flux));
                }
            }
            r.frame_score = sp.diag_frame_score();
            r.frame_action = sp.diag_frame_action();
            r.exclude_reason = sp.diag_exclude_reason();
            r.score_baseline = sp.baseline.clone();
            r.screen_counts = sp.diag_counts();
            r.screen_undo_diag = sp.undo_applied.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
            if opt.screen_apply {
                let already: std::collections::HashSet<i32> = qplan.rejected.iter().map(|(i, _)| *i).collect();
                let mut kept = n as usize - already.len();
                for (i, sc) in sp.scores.iter().enumerate() {
                    match sc.action {
                        quality::ScreenAction::Downweight => {
                            if i < qplan.qw.len() { qplan.qw[i] *= 0.5; }
                        }
                        quality::ScreenAction::Exclude => {
                            if !already.contains(&(i as i32)) && kept > 3 {
                                qplan.rejected.push((i as i32, format!("筛片排除 ({}) 总分 {:.3}", sc.reason.label(), sc.total)));
                                kept -= 1;
                            }
                        }
                        quality::ScreenAction::Keep => {}
                    }
                }
                qplan.rejected.sort_by_key(|(i, _)| *i);
            }
        }
    }
    if opt.hdr_bracket {
        // 只记 requested; effective/曝光组/增益统计对齐后按 valid
        // 帧重算 (见 plans 定版处), 跳过帧不得触发 effective。
        r.hdr_requested = true;
    }
    let q_rejected: HashSet<i32> = qplan.rejected.iter().map(|(i, _)| *i).collect();

    // ---- 对齐相位 ----
    let t_align_start = std::time::Instant::now();
    report(prog, 1, n, "正在对齐星点…");
    let mut anchors: Vec<LAnchor> = vec![LAnchor {
        index: 0,
        stars: ref_align.clone(),
        tf: None,
    }];
    let mut pendings: Vec<LPending> = (1..n)
        .filter(|i| !q_rejected.contains(i))
        .map(|i| LPending {
            index: i,
            align_stars: align_stars_list[i as usize].clone(),
            direct_tried: false,
            chained: false,
            anchor_index: -1,
            tried_anchors: HashSet::new(),
            direct_state: 0,
            pair_fail: 0,
            comp_reject: 0,
            direct_reject: None,
            comp_reject_why: None,
        })
        .collect();
    let mut plans: Vec<LPlan> = vec![LPlan {
        index: 0,
        tf: None,
        gate_stars: ref_stars.clone(),
        chroma_corr: None,
        qw: 1.0,
        gain: 1.0,
        off: [0.0; 3],
    }];
    let mut failed: Vec<i32> = Vec::new();
    let mut progress_made = true;
    // 放宽验收重试 (第二档): 首轮有效帧不足一半 (或不足 2 张) 时,
    // 未对齐帧以放宽门重试一轮 (见 aligner::accept_limits 注释)。
    // 首轮已对齐帧的变换不变; 正常序列不触发, 产物逐字节不变。
    // SF_NO_ACCEPT_RELAX=1 可关 (A/B 验证)。
    let mut relaxed_pass = false;
    // 放宽档 RAII: 守卫活到对齐循环结束, panic/取消 unwind 自动恢复。
    let mut relaxed_guard: Option<crate::aligner::AcceptRelaxedGuard> = None;
    'align_passes: loop {
    while progress_made {
        progress_made = false;
        failed.clear();
        let mut i = 0;
        while i < pendings.len() {
            // 按固定批量并行配准: 同一批共用批首时的锚点集合, 结果按帧序
            // 提交, 因此与核数无关; 失败帧在下一轮用更多锚点重试。
            let k = ALIGN_BATCH.min(pendings.len() - i);
            let (cur_idx, aligned_now) = (pendings[i].index, plans.len() as i32);
            report(
                prog,
                aligned_now.min(n - 1),
                n,
                &format!("正在对齐星点… 已对齐 {}/{} · 正在处理{}", aligned_now, n, frame_name(cur_idx, opt)),
            );
            let results = align_batch(&mut pendings[i..i + k], &anchors, &ref_align, w, h, opt.corr_grid);
            let mut taken = 0;
            for tf in results {
                let slot = i - taken;
                match tf {
                    Some(tf) => {
                        let p = pendings.remove(slot);
                        taken += 1;
                        plans.push(LPlan {
                            index: p.index,
                            tf: Some(tf.clone()),
                            gate_stars: all_stars[p.index as usize].clone(),
                            chroma_corr: None,
                            qw: 1.0,
                            gain: 1.0,
                            off: [0.0; 3],
                        });
                        anchors.push(LAnchor {
                            index: p.index,
                            stars: p.align_stars.clone(),
                            tf: Some(tf.clone()),
                        });
                        let fi = &mut infos[p.index as usize];
                        fi.ok = true;
                        fi.median_residual = tf.median_residual;
                        fi.chained = p.chained;
                        fi.transform = Some(tf.clone());
                        fi.pair_count = tf.pair_count;
                        fi.poly = tf.poly;
                        fi.cubic = tf.cubic;
                        progress_made = true;
                    }
                    None => failed.push(pendings[slot].index),
                }
                i += 1;
            }
            i -= taken;
        }
    }
    // 跨格式星集悬殊组恒走放宽门重试: 机内 JPG 星点膨胀 (Farm 宽度
    // 中位 21px) 质心口径与 RAW 不同, 径向细化后全星表校验中位
    // 1.6–2.0px/命中 48–60%, 过不了常规门 (1.5px/60%) 但过放宽门
    // (2.5px/45%); 若只在过半失败时才放宽, RAW 侧先对齐占半数会
    // 挡住 JPG 侧重试 (valid 3/6 实测)。纯格式组触发条件不变。
    if !relaxed_pass
        && !pendings.is_empty()
        && (plans.len() < 2 || plans.len() * 2 < n as usize || cross_format_disparate)
        && std::env::var_os("SF_NO_ACCEPT_RELAX").is_none()
    {
        relaxed_pass = true;
        for p in pendings.iter_mut() {
            p.direct_tried = false;
            p.chained = false;
            p.anchor_index = -1;
            p.tried_anchors.clear();
            p.direct_state = 0;
            p.pair_fail = 0;
            p.comp_reject = 0;
            p.direct_reject = None;
            p.comp_reject_why = None;
        }
        sum.push_str(&format!(
            "对齐首轮仅 {}/{} 张通过验收, 未对齐帧以放宽验收门重试 (大画布/大光圈饱和星质心噪声口径)\n",
            plans.len(), n
        ));
        relaxed_guard = Some(crate::aligner::AcceptRelaxedGuard::new());
        progress_made = true;
        continue 'align_passes;
    }
    break 'align_passes;
    }
    drop(relaxed_guard);
    for p in &pendings {
        infos[p.index as usize].ok = false;
        r.skipped_indices.push(p.index);
        r.skipped_reasons.push((
            p.index,
            format!(
                "{}：星点无法与参考帧可靠匹配（已尝试 {} 个最近的锚点，单帧上限 {}）：{}",
                frame_name(p.index, opt),
                p.tried_anchors.len(),
                MAX_RESCUE_ANCHORS,
                align_failure_hint(p)
            ),
        ));
    }
    for (qi, why) in &qplan.rejected {
        infos[*qi as usize].ok = false;
        r.skipped_indices.push(*qi);
        r.skipped_reasons.push((*qi, format!("{}：画质剔除，{}", frame_name(*qi, opt), why)));
    }
    r.skipped_reasons.sort_by_key(|(i, _)| *i);
    {
        let ref_fi = &mut infos[0];
        ref_fi.ok = true;
        ref_fi.median_residual = 0.0;
        ref_fi.transform = Some(Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]));
    }
    // 分区对齐残差 (诊断): 每帧 3×3 格, 参考星 -> 目标帧最近星的距离中位数
    for k in 1..infos.len() {
        if !infos[k].ok {
            continue;
        }
        if let Some(tf) = infos[k].transform.clone() {
            if k < align_stars_list.len() {
                infos[k].region_resid =
                    crate::aligner::region_residuals(&ref_align, &align_stars_list[k], &tf, w, h, 3, 3);
            }
        }
    }
    r.valid_frames = plans.len() as i32;
    r.skipped_frames = n - r.valid_frames;
    r.mask_model = if landscape { model.clone() } else { None };
    r.mw_level = opt.mw_enhance;
    for p in plans.iter_mut() {
        let k = p.index as usize;
        if k < qplan.qw.len() {
            p.qw = qplan.qw[k];
            p.gain = qplan.gain[k];
            p.off = qplan.off[k];
        }
    }
    plans.sort_by_key(|p| p.index);
    if opt.hdr_bracket {
        let valid_idx: Vec<usize> = plans.iter().map(|p| p.index.max(0) as usize).collect();
        let st = quality::hdr_valid_stats(&qplan.gain, &qplan.gain_source, &opt.frame_ev, &valid_idx);
        r.hdr_effective = st.effective;
        r.hdr_groups = st.groups;
        r.hdr_gain_min = st.gain_min;
        r.hdr_gain_max = st.gain_max;
        r.hdr_gain_exif = st.gain_exif;
        r.hdr_gain_flux = st.gain_flux;
    }
    // 彗星对齐: 把逐帧预平移复合进星空变换 (map_new(x)=map_old(x+d))。
    // d_i = 彗核在第 i 帧的星空系位置 - 参考历元位置。参考帧 tf 为
    // None (恒等) 时建恒等变换承载平移。偏移为空时整段跳过。
    if !opt.frame_offsets.is_empty() {
        for plan in plans.iter_mut() {
            if let Some(&(dx, dy)) = opt.frame_offsets.get(plan.index as usize) {
                if dx != 0.0 || dy != 0.0 {
                    let mut tf = plan.tf.take().unwrap_or_else(|| {
                        Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
                    });
                    tf.pre_shift = [dx as f64, dy as f64];
                    plan.tf = Some(tf);
                }
            }
        }
        sum.push_str(&format!(
            "彗星对齐预平移已应用: {} 帧偏移 (检查点在本趟禁用)\n",
            opt.frame_offsets.len()
        ));
    }
    let failed_indices: Vec<i32> = pendings.iter().map(|p| p.index).collect();

    // ---- v3.1.4 逐帧低频色度归一化: 校正格生成 ----
    // 每帧色度面先平滑 (3×3 中值 + 高斯 σ3 格 ≈ 48px), 再按该帧变换
    // 采样到参考系, 与参考帧平滑面作差, 逐通道以 (中位 ± 6·MADσ)
    // 鲁棒钳制。校正格在累加两趟 warp 后逐像素扣减 (仅 R/B, G 锚)。
    // 与去光污染/背景拉平的职责边界: 那两者动堆栈后的成品背景;
    // 本项在累加前对齐各帧自身的低频色度 (含光污染色梯度的逐帧
    // 差异), 使均值/中值统计不把帧间色差固化为色斑。
    let mut chroma_frames = 0i32;
    let (mut acc_cgw, mut acc_cgh, mut acc_ccell) = (0i32, 0i32, 0.0f64);
    if opt.chroma_manage && opt.chroma_frame && grid_geom.2 > 0.0 {
        let (cgw, cgh, ccell) = grid_geom;
        if let Some(Some(ref_ch)) = surfaces.get(0) {
            let ref_sm = [
                smooth_chroma_grid(&ref_ch[0], cgw, cgh),
                smooth_chroma_grid(&ref_ch[1], cgw, cgh),
            ];
            let mut dbg_max = 0f32;
            for plan in plans.iter_mut() {
                if plan.index == 0 {
                    continue;
                }
                let tf = match &plan.tf {
                    Some(t) => t,
                    None => continue,
                };
                let surf = match surfaces.get(plan.index as usize) {
                    Some(Some(s)) => s,
                    _ => continue,
                };
                let sm = [
                    smooth_chroma_grid(&surf[0], cgw, cgh),
                    smooth_chroma_grid(&surf[1], cgw, cgh),
                ];
                let mut corr: [Vec<f32>; 2] = [
                    vec![0f32; (cgw * cgh) as usize],
                    vec![0f32; (cgw * cgh) as usize],
                ];
                for c in 0..2 {
                    for gy in 0..cgh {
                        for gx in 0..cgw {
                            let cx = (gx as f64 + 0.5) * ccell;
                            let cy = (gy as f64 + 0.5) * ccell;
                            let (sx, sy) = tf.map(cx, cy);
                            let fx = sx / ccell - 0.5;
                            let fy = sy / ccell - 0.5;
                            let i = (gy * cgw + gx) as usize;
                            // 覆盖有效性: 映射点落在源帧格心包络之外
                            // (旋转后角部常见) 时不外推 — 校正置 0。
                            // run314e 实测: 边缘钳制采样把角部帧的
                            // 色度面边缘值涂抹进参考角, 是 D1 色斑
                            // 上升的主因 (§25)。
                            if fx < 0.0 || fy < 0.0 || fx > (cgw - 1) as f64 || fy > (cgh - 1) as f64
                            {
                                corr[c][i] = 0.0;
                                continue;
                            }
                            let v = sample_chroma_grid(&sm[c], cgw, cgh, fx, fy);
                            corr[c][i] = v - ref_sm[c][i];
                        }
                    }
                    clamp_chroma_grid(&mut corr[c]);
                    for v in corr[c].iter() {
                        if v.abs() > dbg_max {
                            dbg_max = v.abs();
                        }
                    }
                }
                plan.chroma_corr = Some(corr);
                chroma_frames += 1;
            }
            if std::env::var_os("SF_DEBUG").is_some() {
                eprintln!(
                    "[chroma] frames normalized={} grid={}x{} cell={:.1} max|corr|={:.5}",
                    chroma_frames, cgw, cgh, ccell, dbg_max
                );
            }
            if chroma_frames > 0 {
                acc_cgw = cgw;
                acc_cgh = cgh;
                acc_ccell = ccell;
            }
        }
    }
    // drizzle: 后期星表/否决盘换算到网格坐标 ((x+0.5)s-0.5, 半径×s)。
    let ref_stars_g: Vec<Star> = match drizzle_cfg {
        Some(cfg) => ref_stars
            .iter()
            .map(|st| Star {
                x: (st.x + 0.5) * cfg.scale - 0.5,
                y: (st.y + 0.5) * cfg.scale - 0.5,
                ..*st
            })
            .collect(),
        None => ref_stars.clone(),
    };
    let mut veto_pre: Vec<(f32, f32, f32)> = if opt.meteor && opt.meteor_star_veto {
        let base = star_veto_discs(&ref_stars);
        let u = union_star_veto(&plans, &all_stars, &base);
        sum.push_str(&format!("[诊断] 星点否决圆盘: 参考帧 {} + 多帧并集新增 {}\n", base.len(), u.len() - base.len()));
        u
    } else {
        Vec::new()
    };
    // 手动排除区: 归一化坐标 → 全分辨率圆盘, 并入否决盘 (主档), 弱信号通道另行传入
    if let Some(cfg) = drizzle_cfg {
        for d in veto_pre.iter_mut() {
            d.0 = (d.0 + 0.5) * cfg.scale - 0.5;
            d.1 = (d.1 + 0.5) * cfg.scale - 0.5;
            d.2 *= cfg.scale;
        }
    }
    let excl_abs: Vec<(f32, f32, f32)> = exclude_discs_abs(&opt.exclude_norm, opt.exclude_aspect, gw, gh);
    if opt.meteor && !opt.exclude_norm.is_empty() {
        if excl_abs.is_empty() {
            sum.push_str("手动排除区: 预览方向与图像方向不一致 (宽高比不符), 已忽略\n");
        } else {
            veto_pre.extend(excl_abs.iter().copied());
            sum.push_str(&format!("手动排除区: {} 个圆形区域不做流星融合\n", excl_abs.len()));
        }
    }
    let mut trails: Vec<satellite::Trail> = Vec::new();
    let mut acc = LAccum {
        p_sum_r: -1,
        p_sum_g: -1,
        p_sum_b: -1,
        p_sum_w: -1,
        p_sum_sq: -1,
        p_max_r: -1,
        p_max_g: -1,
        p_max_b: -1,
        p_arg: -1,
        p_mean_r: -1,
        p_mean_g: -1,
        p_mean_b: -1,
        p_sig: -1,
        p_cov: -1,
        p_fp_flag,
        noise_sig: 0.0,
        valid: plans.len() as i32,
        skipped: n - plans.len() as i32,
        plans,
        gated: landscape && !model.as_ref().map_or(true, |m| m.all_sky),
        p_silhouette: -1,
        p_partial: -1,
        clip_applied: false,
        var_shifted: false,
        reject_path: String::new(),
        reject_kept: 0,
        reject_rejected: 0,
        chroma_gw: acc_cgw,
        chroma_gh: acc_cgh,
        chroma_cell: acc_ccell,
        decode_secs: 0.0,
    };
    r.chroma_frames = chroma_frames;
    if acc.valid < 2 {
        let mut msg = format!("只有 {} 张能对齐, 无法堆栈。\n", acc.valid);
        if let Some(notice) = skip_notice(&failed_indices, opt) {
            msg.push_str(&notice);
        }
        // 带上首个未对齐帧的具体拒绝原因 (含实测值与门限),
        // 否则用户只看到"无法对齐", 无从判断是云/跑焦还是口径问题。
        if let Some((_, why)) = r.skipped_reasons.first() {
            msg.push_str(&format!("\n首个未对齐帧的原因: {}", why));
        }
        // 明示检测口径, 不整单静默失败: 星点过少/曝光差过大是
        // 包围短曝帧与弥散星云裁切的常见死因, 与后期开关无关。
        let counts: Vec<String> = infos.iter().map(|f| f.star_count.to_string()).collect();
        let levels: Vec<String> = infos.iter().map(|f| f.level.to_string()).collect();
        msg.push_str(&format!(
            "\n各帧检测星点: {} 颗 (检测档位 {})。若星点普遍过少或帧间曝光差过大, 请确认同一场景、参考帧为中间曝光且短曝帧仍有足够星点; 可减少选入张数或换参考帧重试。",
            counts.join("/"), levels.join("/")
        ));
        return Err(msg);
    }
    let t_align = t_align_start.elapsed().as_secs_f64();
    if let Some(cfg) = drizzle_cfg {
        let (jx, jy, bins, nj) = jitter_stats(&infos, w, h);
        r.drizzle_jitter_std = [jx, jy];
        r.drizzle_phase_bins = bins;
        sum.push_str(&format!(
            "drizzle 抖动: {} 帧亚像素相位圆标准差 x {:.2}px / y {:.2}px, 4×4 相位格占用 {}/16\n",
            nj, jx, jy, bins
        ));
        if acc.valid < 8 {
            sum.push_str(&format!(
                "drizzle 提示: 有效帧仅 {} 张 (<8), {:.1}× 网格欠采样填充不足, 收益有限且权重图涨落大\n",
                acc.valid, cfg.scale
            ));
        } else if bins < 8 || (jx < 0.07 && jy < 0.07) {
            sum.push_str(
                "drizzle 提示: 帧间亚像素抖动不足 (相位聚集), drizzle 收益有限, 主要剩避免插值平滑\n",
            );
        }
        if cfg.pixfrac * cfg.scale < 1.05 {
            sum.push_str(&format!(
                "drizzle 提示: pixfrac {:.2}×{:.1}={:.2} 网格 px, drop 覆盖接近孔洞区, 权重图涨落大\n",
                cfg.pixfrac, cfg.scale, cfg.pixfrac * cfg.scale
            ));
        }
    }
    let t_accum_start = std::time::Instant::now();

    // ---- 累加相位 ----
    let mut aopt = opt.clone();
    // HDR requested 但 effective=0 (no_bracket): 累积端饱和权重/
    // max 挡削顶/中值挡削顶全部关, 回 hdr=0 累积口径逐字节;
    // requested/effective/groups diag 与摘要明示保留 (r/opt 不动)。
    if !hdr_accum_enabled(opt.hdr_bracket, r.hdr_effective) {
        aopt.hdr_bracket = false;
    }
    if opt.meteor {
        aopt.meteor_skip = meteor_skip_frames(&infos);
    }
    // 紫色修复①: 剪影冻结因子平面 (默认开, SF_PURPLE_CARVE=0 关)。
    // 参考帧底图 gamma 编码后做连通暗剪影追踪, 非参考帧在剪影处
    // 累积权重归零, 柱体/树干上段按地面冻结参考帧。因子平面随
    // 检查点 journal 持久化 (plane_slot::SILHOUETTE), 断点恢复后
    // 累积门控与调性压暗继续生效, 与不中断产物一致。
    if purple_enabled("SF_PURPLE_CARVE") && landscape {
        if let Some(model) = model.as_ref().filter(|m| !m.all_sky) {
            let p_base = store.alloc(U32)?;
            let lut = build_gamma8_lut();
            src.begin_frame(0)?;
            let base_res = (|| -> LRes<()> {
                for y0 in (0..h).step_by(BAND_READ as usize) {
                    let y1 = (y0 + BAND_READ).min(h);
                    let rows = y1 - y0;
                    let bn = (rows * w) as usize;
                    let mut b_r = vec![0f32; bn];
                    let mut b_g = vec![0f32; bn];
                    let mut b_b = vec![0f32; bn];
                    src.read_band(y0, y1, &mut b_r, &mut b_g, &mut b_b)?;
                    let mut packed = vec![0i32; bn];
                    for j in 0..bn {
                        let rr = clamp255((gamma8(&lut, b_r[j] as f64 * ref_expo) as f32).round() as i32);
                        let gg = clamp255((gamma8(&lut, b_g[j] as f64 * ref_expo) as f32).round() as i32);
                        let bb = clamp255((gamma8(&lut, b_b[j] as f64 * ref_expo) as f32).round() as i32);
                        packed[j] = crate::post::pack_argb(rr, gg, bb);
                    }
                    store.write_band_i(p_base, y0, &packed, rows)?;
                }
                Ok(())
            })();
            src.end_frame();
            base_res?;
            acc.p_silhouette = build_silhouette_factor_s(store, p_base, model, w, h)?;
            store.free_plane(p_base);
        }
    }
    // 部分冻结选区平面 (模式 0 时恒 -1, 累积权重逐位不变)。
    if opt.partial_mode != PARTIAL_AVG {
        acc.p_partial = build_partial_plane(store, opt, w, h)?;
        let mode_name = if opt.partial_mode == PARTIAL_FREEZE { "冻参考帧" } else { "时序中值" };
        if acc.p_partial >= 0 {
            sum.push_str(&format!("部分冻结: 选区内{} (选区外正常堆栈)\n", mode_name));
        } else {
            sum.push_str("部分冻结: 已选模式但无选区 (未涂抹/矩形无效), 本次按平均处理\n");
        }
    }
    if opt.hdr_bracket {
        sum.push_str(&format!(
            "HDR 包围增益 (仅成功对齐帧): 已匹配 {}/{} 帧, 增益范围 {:.2}–{:.2} (EXIF 真值 {} 帧 / 星流量估计 {} 帧{}\n",
            r.hdr_gain_exif + r.hdr_gain_flux,
            (r.valid_frames - 1).max(0),
            r.hdr_gain_min, r.hdr_gain_max, r.hdr_gain_exif, r.hdr_gain_flux,
            if r.skipped_frames > 0 {
                format!("; 跳过 {} 帧不计入曝光组", r.skipped_frames)
            } else { String::new() }
        ));
        // requested/effective 分开报, 不静默劣化: 未检出曝光差时
        // 饱和权重与高光滚降均不启用 (aopt 已关, 逐字节回 hdr=0
        // 累积口径), 摘要明说, 用户可据此判断是否选错帧组/参考帧。
        if r.hdr_effective {
            sum.push_str(&format!(
                "HDR 包围合成: 已生效 (曝光组 {}, 增益 {:.2}–{:.2}, EXIF 真值 {} 帧/星流量 {} 帧; 饱和感知权重 + 8bit 高光滚降)\n",
                r.hdr_groups, r.hdr_gain_min, r.hdr_gain_max, r.hdr_gain_exif, r.hdr_gain_flux
            ));
        } else {
            sum.push_str(&format!(
                "HDR 包围合成: 已开启但未检出包围曝光差 (曝光组 {}, 增益 {:.2}–{:.2}), 按普通堆栈处理 (饱和权重与高光滚降均未启用, 与未开 HDR 同口径); 请确认选入不同曝光帧且参考帧为中间曝光\n",
                r.hdr_groups, r.hdr_gain_min, r.hdr_gain_max
            ));
        }
        if r.checkpoint_unavailable.is_empty() {
            sum.push_str("检查点: HDR 开启时禁用 (journal 槽位已满, 中断后从头算)\n");
        }
    }
    accumulate_phase(src, store, &mut acc, &aopt, prog, n, w, h, gw, gh)?;
    // 累积后全部平面为网格几何: 影子尺寸 (drizzle 关时 gw=w 不变;
    // 地景/部分冻结路径 drizzle 已在 stack() 拒绝, 不受影响)。
    let (w, h) = (gw, gh);
    // 中值模式: 累积后选区内真中值混入均值平面 (流星融合之前,
    // 且 max 平面已抑制选区注入, 鬼影不会被融合带回)。
    if opt.partial_mode == PARTIAL_MEDIAN && acc.p_partial >= 0 {
        report(prog, acc.valid, n, "正在做选区时序中值…");
        median_blend_pass(src, store, &acc, &aopt, acc.p_partial, w, h)?;
    }
    if acc.p_partial >= 0 {
        store.free_plane(acc.p_partial);
        acc.p_partial = -1;
    }
    // 剪影因子平面保留到调性阶段 (tone_phase 内按地面压暗后释放)。
    let p_silhouette = acc.p_silhouette;
    acc.p_silhouette = -1;
    // v68.23: 后期阶段前景排除 (纯净平滑/梯度/MW/调性 LC 共用剪影
    // 因子; SF_NO_FG_POST=1 回退旧行为供 A/B)。
    let p_fg_post = if std::env::var("SF_NO_FG_POST").map(|v| v == "1").unwrap_or(false) {
        -1
    } else {
        p_silhouette
    };
    // v68.23: 纯净平滑与调性 LC 只排除"天空侧前景"(模型地平线
    // 以上的树冠等)。地面整片排除会让 LC 加权模糊在地平线下
    // 只剩天空辉光参照, det 钳满把地面带抬成紫色噪带 (全分
    // Small Tree 实测), 且地面失去平滑。MW/梯度仍用完整因子。
    let mut p_fg_sky = -1i32;
    if p_fg_post >= 0 {
        if let Some(model) = model.as_ref() {
            if model.horizon.len() == w as usize {
                p_fg_sky = store.alloc(F32)?;
                for y0 in (0..h).step_by(256) {
                    let rows = 256.min(h - y0);
                    let mut band = posts::band_f(store, p_fg_post, w, y0, rows)?;
                    for ly in 0..rows {
                        let y = (y0 + ly) as f32;
                        let b = (ly * w) as usize;
                        for x in 0..w as usize {
                            if y >= model.horizon[x] {
                                band[b + x] = 0.0;
                            }
                        }
                    }
                    store.write_band_f(p_fg_sky, y0, &band, rows)?;
                }
            }
        }
    }
    r.purity_clip_applied = acc.clip_applied;
    r.reject_path = acc.reject_path.clone();
    r.reject_kept = acc.reject_kept;
    r.reject_rejected = acc.reject_rejected;
    let p_img = [acc.p_mean_r, acc.p_mean_g, acc.p_mean_b];
    dump_stage_s(store, p_img, w, h, "0_accum");
    // 计时: 累加段墙钟 (含其中解码, 结算时扣) + 流星融合段开始
    let t_accum_span = t_accum_start.elapsed().as_secs_f64();
    let decode_passes = acc.decode_secs;
    let t_fusion_start = std::time::Instant::now();
    let mut t_mw = 0f64;
    let mut t_chroma = 0f64;
    let mut t_recon = 0f64;
    let mut t_export = 0f64;
    // v3.1.6 线四: 后期子项细分 (只读打点) — v3.1.5 真机后期
    // 115.2s 中 MW/色度/重建子项只覆盖 70.5s, 余 ~45s 无归属;
    // 本版起纯净平滑/背景拉平/尖峰清理/末端调性各自计时。
    let mut t_purity = 0f64;
    let mut t_flat = 0f64;
    let mut t_spike = 0f64;
    let mut t_tone = 0f64;
    let mut t_ground = 0f64;

    // ---- 线性域组装 ----
    let mut changed = [0i32; 5];
    let mut p_protect: i32;
    let mut p_weak = -1i32;
    let (mut t_f_bg, mut t_f_main, mut t_f_weak) = (0f64, 0f64, 0f64);
    if opt.meteor {
        report(prog, acc.valid, n, "正在融合流星…");
        let t_fb = std::time::Instant::now();
        let p_bg = [
            posts::background_layer_s(store, p_img[0], w, h)?,
            posts::background_layer_s(store, p_img[1], w, h)?,
            posts::background_layer_s(store, p_img[2], w, h)?,
        ];
        // 修复 #1: 削顶感知重建 (融合前修正 max 平面的被削通道)。
        // HDR 生效时短曝帧已真实恢复高光, 重建的平台假设 (削顶
        // 平台≈1) 不成立会二次抬升 (半合成 core 均值 0.88→1.43),
        // 故 HDR 生效时跳过两处削顶重建; 同曝光开 HDR 不跳过。
        if opt.clip_reconstruct && !r.hdr_effective {
            r.clip_reconstructed = posts::reconstruct_clip_s(
                store,
                p_img,
                [acc.p_max_r, acc.p_max_g, acc.p_max_b],
                acc.p_cov,
                p_bg,
                w,
                h,
                acc.noise_sig,
            )?;
        }
        let veto_discs: Vec<(f32, f32, f32)> = veto_pre;
        t_f_bg = t_fb.elapsed().as_secs_f64();
        let t_fm = std::time::Instant::now();
        let p_before = if opt.meteor_trails_only && acc.p_arg >= 0 {
            let mut b = [-1i32; 3];
            for c in 0..3 {
                b[c] = store.alloc(F32)?;
                copy_f32_plane(store, p_img[c], b[c], w, h)?;
            }
            Some(b)
        } else {
            None
        };
        let p_meteor = store.alloc_zeroed(U8)?;
        changed[0] = posts::blend_meteor_cov_s(
            store,
            p_img,
            [acc.p_max_r, acc.p_max_g, acc.p_max_b],
            acc.p_cov,
            p_bg,
            p_meteor,
            w,
            h,
            acc.noise_sig,
            &veto_discs,
            acc.p_arg,
            if opt.meteor_sky_strict { posts::METEOR_SKY_NSIG } else { 0.0 },
            acc.p_sig,
            if opt.meteor_sky_strict { posts::METEOR_SKY_RATIO } else { 0.0 },
            acc.valid,
        )?;
        if acc.p_sig >= 0 {
            store.free_plane(acc.p_sig);
            acc.p_sig = -1;
        }
        t_f_main = t_fm.elapsed().as_secs_f64();
        let t_fw = std::time::Instant::now();
        p_weak = store.alloc_zeroed(U8)?;
        let ws = posts::blend_meteor_weak_s(
            store,
            p_img,
            [acc.p_max_r, acc.p_max_g, acc.p_max_b],
            acc.p_cov,
            p_bg,
            p_weak,
            w,
            h,
            acc.noise_sig,
            &excl_abs,
        )?;
        t_f_weak = t_fw.elapsed().as_secs_f64();
        // 直线轨迹诊断 (只读): 主档 + 弱信号注入像素按帧做霍夫, 报告长直线
        if acc.p_arg >= 0 {
            let min_len = 0.12 * (w.min(h) as f32);
            r.line_diag = match satellite::scan_injection_lines(store, p_meteor, p_weak, acc.p_arg, w, h, min_len) {
                Ok((hits, edge)) => satellite::report(&hits, min_len, edge),
                Err(e) => format!("  [诊断] 直线轨迹检查失败: {}\n", e),
            };
        }
        changed[1] = ws.kept_pixels;
        if let Some(before) = p_before {
            let min_len = 0.12 * (w.min(h) as f32);
            let t = satellite::keep_trails(store, p_img, before, p_meteor, p_weak, acc.p_arg, w, h, min_len)?;
            r.line_diag.push_str(&format!(
                "流星融合轨迹检出（分类前）: {} 条, 主档 {} px / 弱信号 {} px, 其余已撤销\n",
                t.list.len(), t.main_px, t.weak_px
            ));
            // 弱流星 A/B 状态明示 (默认全开, env 可关; 不静默)
            let (blob_a, blob_b, blob_len, blob_aspect) = satellite::blob_ab_state();
            r.line_diag.push_str(&format!(
                "弱流星保留: A(blob门{:.0}px/{:.1}) requested={} effective={}; B(共线碎片桥接) requested={} effective={}\n",
                blob_len, blob_aspect,
                if blob_a { "on" } else { "off" }, if blob_a { "on" } else { "off" },
                if blob_b { "on" } else { "off" }, if blob_b { "on" } else { "off" }
            ));
            changed[0] = t.main_px;
            changed[1] = t.weak_px;
            trails = t.list;
            // 先按频闪判定 (决定填不填缺口), 填完再记增量
            satellite::record_delta(store, p_img, before, &mut trails, w)?;
            let craft_diag = satellite::classify_with_diag(&mut trails, w);
            // 流星加强规划须在 revert 前 (孤立度含 craft 邻居);
            // level0 时全增益1.0, 后续 apply 跳过, 逐字节不变。
            let (enh_gains_all, mut enh_diag) =
                satellite::plan_enhance(&trails, acc.noise_sig, opt.meteor_enhance);
            let enh_keep: Vec<bool> = trails.iter().map(|t| !t.craft).collect();
            // R56: 默认自动剔除疑似飞机/卫星轨迹，仅保留真流星。
            // 如需在成片中保留并手动勾选，可设 SF_KEEP_CRAFT=1。
            let keep_craft = std::env::var("SF_KEEP_CRAFT").map(|v| v == "1").unwrap_or(false);
            let (rm_n, rm_px) = if keep_craft {
                (0, 0)
            } else {
                satellite::revert_craft_trails(
                    store, p_img, before, p_meteor, p_weak, &mut trails, w,
                )?
            };
            // diag 在实际删除之后写: effective/删除计数如实, 不写死 requested
            r.line_diag.push_str(&craft_diag.summary_line(keep_craft, rm_n));
            if !keep_craft {
                if rm_n > 0 {
                    r.line_diag.push_str(&format!(
                        "已自动剔除疑似飞机/卫星轨迹: {} 条（{} px，如需保留可设 SF_KEEP_CRAFT=1）\n",
                        rm_n, rm_px
                    ));
                }
            }
            let filled = satellite::fill_trail_gaps(store, p_img, p_meteor, &mut trails, w, h)?;
            if filled > 0 {
                r.line_diag.push_str(&format!("轨迹缺口回填: {} px\n", filled));
            }
            satellite::record_delta(store, p_img, before, &mut trails, w)?;
            satellite::record_before(store, before, &mut trails, w, h)?;
            // 加强作用于 p_img 并同步 delta: 静态图/预览/视频补丁
            // (build_trail_patch keep侧) 共用同一增量。keep_craft 时
            // trails 未删, 增益按原下标; 正常时按保留顺序对齐。
            let enh_gains: Vec<f32> = if keep_craft { enh_gains_all.clone() } else {
                enh_gains_all.iter().zip(&enh_keep)
                    .filter(|(_, k)| **k).map(|(g, _)| *g).collect()
            };
            if opt.meteor_enhance != 0 {
                satellite::apply_enhance(store, p_img, &mut trails, &enh_gains, w, &mut enh_diag)?;
            }
            r.meteor_enhance_level = enh_diag.requested;
            r.meteor_enhance_planned = enh_diag.planned as i32;
            r.meteor_enhance_applied_px = enh_diag.applied_px as i64;
            r.line_diag.push_str(&enh_diag.summary_line());
            // D: 分类后保留口径与分类前检出数分开写, 避免「只保留 N 条」
            // 实际含待剔除飞行器的误读 (真机 116 DNG 趟 5 vs 4)。
            let n_craft = trails.iter().filter(|t| t.craft).count();
            r.line_diag.push_str(&format!(
                "分类后保留轨迹: {} 条（流星 {} 条 / 疑似飞机/卫星 {} 条）\n",
                trails.len(),
                trails.len() - n_craft,
                n_craft
            ));
            for (k, t) in trails.iter().enumerate() {
                r.line_diag.push_str(&format!(
                    "  轨迹 {}: {} · {} · 长 {:.0} px\n",
                    k + 1,
                    if t.craft { format!("疑似飞机/卫星 ({})", t.why) } else { "流星".to_string() },
                    frame_name(t.frame as i32, opt),
                    t.len()
                ));
            }
            for c in 0..3 {
                store.free_plane(before[c]);
            }
        }
        if !aopt.meteor_skip.is_empty() {
            let names: Vec<String> = aopt.meteor_skip.iter().map(|i| i.to_string()).collect();
            r.line_diag.push_str(&format!("对齐偏差大、未参与流星融合的帧序: {}\n", names.join(", ")));
        }
        changed[2] = ws.kept_components;
        changed[3] = ws.rejected_components;
        changed[4] = ws.candidates;
        for c in 0..3 {
            store.free_plane(p_bg[c]);
        }
        r.meteor_changed = changed[0];
        r.meteor_weak_changed = changed[1];
        r.weak_kept_components = changed[2];
        r.weak_candidates = changed[4];
        r.weak_rejected_components = ws.rejected_components;
        r.weak_mask_plane = p_weak;
        p_protect = build_protect_mask_s(store, &ref_stars_g, p_meteor, p_weak, w, h)?;
        store.free_plane(p_meteor);
    } else {
        p_protect = build_protect_mask_s(store, &ref_stars_g, -1, -1, w, h)?;
    }
    let t_fusion = t_fusion_start.elapsed().as_secs_f64();
    let t_post_start = std::time::Instant::now();
    if acc.p_max_r >= 0 {
        store.free_plane(acc.p_max_r);
        store.free_plane(acc.p_max_g);
        store.free_plane(acc.p_max_b);
        acc.p_max_r = -1;
        acc.p_max_g = -1;
        acc.p_max_b = -1;
    }
    if acc.p_arg >= 0 {
        store.free_plane(acc.p_arg);
        acc.p_arg = -1;
    }
    // 修复 #6 (v3.1.2): 星核削顶重建 (堆栈均值图, 流星融合之后、
    // 背景平滑之前)。排除掩膜只用弱信号掩膜: 主档流星掩膜在亮星核
    // 处大面积命中 (max/mean 对比), 会把目标星核全部误杀 (§22 实
    // 测); 弱掩膜在星核处覆盖率为 0, 只挡真瞬变细线。
    // 见 posts::reconstruct_star_cores_s。
    let t_rc = std::time::Instant::now();
    if opt.clip_reconstruct && r.hdr_effective {
        sum.push_str("星核削顶重建: HDR 包围已生效, 短曝帧真实恢复高光, 跳过平台假设重建\n");
    }
    if opt.clip_reconstruct && !r.hdr_effective {
        let bg_pre = posts::estimate_background_s(store, p_img, w, h)?;
        let bg_lum_pre = bg_pre.map_or(0.015, |b| 0.299 * b[0] + 0.587 * b[1] + 0.114 * b[2]);
        let sstats = posts::reconstruct_star_cores_s(
            store,
            p_img,
            -1,
            p_weak,
            &ref_stars_g,
            w,
            h,
            acc.noise_sig,
            bg_lum_pre as f32,
        )?;
        r.star_clip_reconstructed = sstats.lift_px;
        r.star_clip_cores = sstats.lift_cores;
        r.cascade_reconstructed = sstats.cascade_px;
        r.cascade_cores = sstats.cascade_cores;
        r.diffuse_lifted = sstats.diffuse_px;
        r.diffuse_blobs = sstats.diffuse_blobs;
    }
    t_recon += t_rc.elapsed().as_secs_f64();
    // v68.40 C线②: 低覆盖边缘色度中位修复 (默认开,
    // SF_EDGE_REPAIR=0 关; 见 posts::edge_chroma_repair_s)。
    // 在纯净平滑/拉平/MW 之前, cov 平面尚存活。
    // v68.33 合并: 与 A 线 dump_stage/SF_NO_PURITY_SMOOTH 同
    // 插入点手工合并, 边缘修复在 purity 之前、dump 之后段前。
    let _edge_repair_frac = if landscape {
        0.0
    } else {
        posts::edge_chroma_repair_s(store, p_img, acc.p_cov, acc.valid, w, h)?
    };
    dump_stage_s(store, p_img, w, h, "1_recon");
    // v68.41 M42 攻坚: 亮天空门 rel_pre 估计 (后期前, 与
    // tone 端 rel 同口径估计器; 非深空档清状态防跨跑残留)。
    if posts::ds_tex() {
        let bg_pre = posts::estimate_background_s(store, p_img, w, h)?;
        let bg_lum_pre = bg_pre.map_or(0.015, |b| 0.299 * b[0] + 0.587 * b[1] + 0.114 * b[2]);
        let rel_pre = posts::estimate_rel_noise_s(store, p_img, w, h, bg_lum_pre)?;
        posts::set_ds_rel(rel_pre);
        if std::env::var("SF_DEBUG").is_ok() {
            eprintln!("[ds-bright] rel_pre={:?} bright={}", rel_pre, posts::ds_bright());
        }
    } else {
        posts::set_ds_rel(None);
    }
    // v68.37 诊断: SF_NO_PURITY_SMOOTH=1 只关背景平滑 (sigma 截断保留)
    if opt.purity && std::env::var("SF_NO_PURITY_SMOOTH").is_err() {
        let t_pu = std::time::Instant::now();
        posts::smooth_background_s(store, p_img, w, h, p_protect, opt.denoise_level, p_fg_sky, p_fg_post)?;
        t_purity += t_pu.elapsed().as_secs_f64();
    }
    dump_stage_s(store, p_img, w, h, "2_purity");
    let bg_est = posts::estimate_background_s(store, p_img, w, h)?;
    let bg_lum = bg_est.map_or(0.015, |b| 0.299 * b[0] + 0.587 * b[1] + 0.114 * b[2]);

    let mut flat_corr = 0f64;
    // v3.1.4: 地景模式下供色度治理豁免地面用的天空掩膜平面
    let mut p_exempt = -1i32;
    if landscape {
        let model = model.as_ref().unwrap();
        let offset_px = (opt.horizon_offset_frac * h as f32).round() as i32;
        let feather_frac: f32 = std::env::var("SF_FEATHER_FRAC").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0025); // v68.24: 羽化 1%->0.25% 短边 (全分 40px->10px) 保枝叶; SF_FEATHER_FRAC=0.01 回旧
        let feather = ((feather_frac * w.min(h) as f32).round() as i32).max(6);
        let p_mask_f = rasterize_mask_s(store, model, offset_px, feather as f32, w, h)?;
        // 参考帧底图 gamma 编码 (剪影雕刻用)
        let p_base = store.alloc(U32)?;
        let lut = build_gamma8_lut();
        let t_bf = std::time::Instant::now();
        src.begin_frame(0)?;
        t_decode += t_bf.elapsed().as_secs_f64();
        let base_res = (|| -> LRes<()> {
            for y0 in (0..h).step_by(BAND_READ as usize) {
                let y1 = (y0 + BAND_READ).min(h);
                let rows = y1 - y0;
                let bn = (rows * w) as usize;
                let mut b_r = vec![0f32; bn];
                let mut b_g = vec![0f32; bn];
                let mut b_b = vec![0f32; bn];
                src.read_band(y0, y1, &mut b_r, &mut b_g, &mut b_b)?;
                let mut packed = vec![0i32; bn];
                for j in 0..bn {
                    let rr = clamp255((gamma8(&lut, b_r[j] as f64 * ref_expo) as f32).round() as i32);
                    let gg = clamp255((gamma8(&lut, b_g[j] as f64 * ref_expo) as f32).round() as i32);
                    let bb = clamp255((gamma8(&lut, b_b[j] as f64 * ref_expo) as f32).round() as i32);
                    packed[j] = crate::post::pack_argb(rr, gg, bb);
                }
                store.write_band_i(p_base, y0, &packed, rows)?;
            }
            Ok(())
        })();
        src.end_frame();
        base_res?;
        carve_silhouettes_s(store, p_mask_f, p_base, model, offset_px, feather as f32, w, h)?;
        if skymask::mask_v2_enabled() {
            // v68.28 融合 v2 顺序: DP 脊线 -> motion 证据 (ds2 面积平均 +
            // logit 非对称) -> semantic 全域置信约束 (亮度+motion 反证
            // 否决) -> guided 最后吸附 (AI 开/关都跑, 与预览同参) ->
            // semantic re-clamp (防 guided 越界印纹理)。旧顺序 semantic
            // 被 gate 锁在脊线 ±5px 且被 motion 全图覆写, 树冠零作用。
            let (motion_frames, evidence) =
                refine_mask_with_motion_s(src, store, p_mask_f, &acc.plans, acc.noise_sig as f32, w, h)?;
            if motion_frames > 0 {
                sum.push_str(&format!("天空蒙版: 已启用多帧运动一致性精修 ({} 帧)\n", motion_frames));
            }
            if let Ok(prefix) = std::env::var("SF_DUMP_MASK_STAGE") {
                dump_mask_plane_s(store, p_mask_f, w, h, &format!("{prefix}.motion.f32"));
            }
            let mut sem_applied: Option<(i32, i32, f32)> = None;
            if let Some((ref sem, sw, sh, sweight)) = opt.semantic_mask {
                let ar_img = w as f32 / h.max(1) as f32;
                let ar_sem = sw as f32 / sh.max(1) as f32;
                if sw > 0 && sh > 0 && (sw == sh || (ar_img - ar_sem).abs() / ar_img.max(1e-4) <= 0.05) {
                    fuse_semantic_banded_s(
                        store, p_mask_f, p_base, sem, sw, sh, sweight,
                        evidence.as_ref(), w, h,
                    )?;
                    sem_applied = Some((sw, sh, sweight));
                } else {
                    sum.push_str("天空蒙版: AI 语义分割方向与画面不一致, 已忽略\n");
                }
            }
            if let Ok(prefix) = std::env::var("SF_DUMP_MASK_STAGE") {
                dump_mask_plane_s(store, p_mask_f, w, h, &format!("{prefix}.sem.f32"));
            }
            let (gr, geps) = skymask::guided_params();
            guided_filter_banded_s(store, p_mask_f, p_base, w, h, gr, geps)?;
            if let Some((sw, sh, sweight)) = sem_applied {
                if let Some((ref sem, _, _, _)) = opt.semantic_mask {
                    fuse_semantic_banded_s(
                        store, p_mask_f, p_base, sem, sw, sh, sweight,
                        evidence.as_ref(), w, h,
                    )?;
                }
                sum.push_str(&format!(
                    "天空蒙版: 已融合 AI 语义分割 ({}×{}, 权重 {:.2}, 全域置信约束) + Guided Filter\n",
                    sw, sh, sweight
                ));
            }
            if let Ok(prefix) = std::env::var("SF_DUMP_MASK_STAGE") {
                dump_mask_plane_s(store, p_mask_f, w, h, &format!("{prefix}.guided.f32"));
            }
            store.free_plane(p_base);
        } else {
            // SF_MASK_V2=0: v68.27 旧口径逐式保留 (gate 融合 + guided 仅
            // AI 开 + motion ds4 点采样全图覆写), 产物逐字节回旧版。
            if let Some((ref sem, sw, sh, sweight)) = opt.semantic_mask {
                let ar_img = w as f32 / h.max(1) as f32;
                let ar_sem = sw as f32 / sh.max(1) as f32;
                if sw > 0 && sh > 0 && (sw == sh || (ar_img - ar_sem).abs() / ar_img.max(1e-4) <= 0.05) {
                    let npix = (w as usize) * (h as usize);
                    let mut mask_all = vec![0f32; npix];
                    let mut base_all = vec![0i32; npix];
                    for y0 in (0..h).step_by(BAND_READ as usize) {
                        let rows = BAND_READ.min(h - y0);
                        let off = (y0 as usize) * (w as usize);
                        let bn = (rows as usize) * (w as usize);
                        store.read_band_f(p_mask_f, y0, &mut mask_all[off..off + bn], rows)?;
                        store.read_band_i(p_base, y0, &mut base_all[off..off + bn], rows)?;
                    }
                    skymask::fuse_semantic_prior(&mut mask_all, sem, sw, sh, w, h, sweight);
                    skymask::guided_filter_mask(&mut mask_all, &base_all, w, h, 6, 0.008);
                    for y0 in (0..h).step_by(BAND_READ as usize) {
                        let rows = BAND_READ.min(h - y0);
                        let off = (y0 as usize) * (w as usize);
                        let bn = (rows as usize) * (w as usize);
                        store.write_band_f(p_mask_f, y0, &mask_all[off..off + bn], rows)?;
                    }
                    sum.push_str(&format!(
                        "天空蒙版: 已融合 AI 语义分割 ({}×{}, 权重 {:.2}) + Guided Filter\n",
                        sw, sh, sweight
                    ));
                } else {
                    sum.push_str("天空蒙版: AI 语义分割方向与画面不一致, 已忽略\n");
                }
            }
            store.free_plane(p_base);
            let (motion_frames, _evidence) =
                refine_mask_with_motion_s(src, store, p_mask_f, &acc.plans, acc.noise_sig as f32, w, h)?;
            if motion_frames > 0 {
                sum.push_str(&format!("天空蒙版: 已启用多帧运动一致性精修 ({} 帧)\n", motion_frames));
            }
        }
        let p_mask = p_mask_f; // F32 平面 (Java 为 FP16, 值等价)
        if let Ok(path) = std::env::var("SF_DUMP_MASK_PLANE") {
            dump_mask_plane_s(store, p_mask, w, h, &path);
        }
        let paint = opt.mask_paint.as_deref().filter(|p| p.fits(w, h));
        if let Some(pt) = paint {
            for y0 in (0..h).step_by(BAND_READ as usize) {
                let rows = BAND_READ.min(h - y0);
                let mut mb = posts::band_f(store, p_mask, w, y0, rows)?;
                pt.apply(&mut mb, y0, w, h);
                store.write_band_f(p_mask, y0, &mb, rows)?;
            }
            if pt.format == 2 {
                sum.push_str(&format!(
                    "天空蒙版: 已套用像素级手动涂抹 ({}×{} alpha 平面, 覆盖 {:.1}%, 手动权重 {:.2}, 优先于 AI/DP/motion)\n",
                    pt.w, pt.h, pt.coverage_frac() * 100.0, pt.weight));
            } else {
                sum.push_str("天空蒙版: 已套用手动涂抹\n");
            }
        } else if opt.mask_paint.is_some() {
            sum.push_str("天空蒙版: 涂抹方向与画面不一致, 已忽略\n");
        }
        // 调试: 涂抹套用后的最终蒙版平面 (默认关, 不影响产物)。
        if let Ok(path) = std::env::var("SF_DUMP_MASK_FINAL") {
            dump_mask_plane_s(store, p_mask, w, h, &path);
        }
        if opt.remove_gradient || opt.bg_extract {
            report(prog, acc.valid, n, "正在去除光污染梯度…");
            let t_fl = std::time::Instant::now();
            // R57: 地景模式梯度拉平权重在地平线以上 6% 画高内 smoothstep 渐隐到 0，
            // 紧贴山脊线一带保持原始亮度过渡，彻底消除残余发花过渡边。
            let p_flat_mask = if model.all_sky {
                p_mask
            } else {
                let fade_h = (0.06 * h as f32).max(120.0);
                let p = store.alloc(F32)?;
                for y0 in (0..h).step_by(BAND_READ as usize) {
                    let rows = BAND_READ.min(h - y0);
                    let mut mb = posts::band_f(store, p_mask, w, y0, rows)?;
                    for ly in 0..rows as usize {
                        let y = (y0 + ly as i32) as f32;
                        let b = ly * w as usize;
                        for x in 0..w as usize {
                            let t = ((model.horizon[x] + offset_px as f32 - y) / fade_h).clamp(0.0, 1.0);
                            mb[b + x] *= t * t * (3.0 - 2.0 * t);
                        }
                    }
                    store.write_band_f(p, y0, &mb, rows)?;
                }
                p
            };
            if opt.remove_gradient {
                posts::flatten_sky_gradient_s(store, p_img, p_flat_mask, w, h, p_fg_post)?;
            }
            if opt.bg_extract {
                let d = posts::bg_extract_s(store, p_img, p_flat_mask, w, h)?;
                r.bg_extract_requested = true;
                r.bg_extract_effective = d.effective;
                r.bg_extract_diag = d.to_diag_string();
            }
            if p_flat_mask != p_mask {
                store.free_plane(p_flat_mask);
            }
            t_flat += t_fl.elapsed().as_secs_f64();
        }
        if opt.mw_enhance != MW_OFF {
            report(prog, acc.valid, n, "正在增强银河…");
            let gains = if opt.mw_enhance >= 2 {
                opt.mw_strong_gains
            } else {
                posts::MW_GAINS_STD
            };
            let t_mwv = std::time::Instant::now();
            // 地景模式: 银河增强权重在地平线以上 220px 内渐隐到 0。
            // 树冠下/地平线辉光区在蒙版里是天空, MW 多尺度增益会把辉光
            // 增强成带直边的橙色矩形带 (2026-12-15 Small Tree JPG 复现,
            // mw=0 时整带消失); 辉光本就不是银河结构, 近地平线不增强。
            let p_mw_mask = if model.all_sky {
                p_mask
            } else {
                let p = store.alloc(F32)?;
                for y0 in (0..h).step_by(BAND_READ as usize) {
                    let rows = BAND_READ.min(h - y0);
                    let mut mb = posts::band_f(store, p_mask, w, y0, rows)?;
                    for ly in 0..rows as usize {
                        let y = (y0 + ly as i32) as f32;
                        let b = ly * w as usize;
                        for x in 0..w as usize {
                            let t = ((model.horizon[x] - y) / 220.0).clamp(0.0, 1.0);
                            mb[b + x] *= t * t * (3.0 - 2.0 * t);
                        }
                    }
                    store.write_band_f(p, y0, &mb, rows)?;
                }
                p
            };
            posts::enhance_milky_way_s(
                store,
                p_img,
                w,
                h,
                opt.mw_enhance,
                gains,
                p_protect,
                p_mw_mask,
                bg_lum,
                par_threads(opt),
                p_fg_post,
            )?;
            if p_mw_mask != p_mask {
                store.free_plane(p_mw_mask);
            }
            t_mw += t_mwv.elapsed().as_secs_f64();
        }
        // 兜底 (2026-12-23 真机): all_sky 误判时 semantic/paint 已在
        // 蒙版里压出地面, 旧门控只看 all_sky/paint 会整段跳过冻结合成,
        // 地景被天空堆栈吃掉。最终蒙版地面占比 >0.5% 即合成。
        let mask_ground_frac = if model.all_sky && !paint.map_or(false, |p| p.has_ground()) {
            let (mut g, mut tot) = (0u64, 0u64);
            for y0 in (0..h).step_by(4) {
                let mb = posts::band_f(store, p_mask, w, y0, 1)?;
                for x in (0..w as usize).step_by(4) {
                    tot += 1;
                    if mb[x] < 0.5 { g += 1; }
                }
            }
            if tot > 0 { g as f64 / tot as f64 } else { 0.0 }
        } else {
            0.0
        };
        if mask_ground_frac > 0.005 {
            sum.push_str(&format!(
                "天空蒙版: 自动地平线未检出, 但最终蒙版含 {:.1}% 地面 (AI/涂抹), 仍合成冻结地面\n",
                mask_ground_frac * 100.0));
        }
        if !model.all_sky || paint.map_or(false, |p| p.has_ground()) || mask_ground_frac > 0.005 {
            report(prog, acc.valid, n, "正在合成冻结地面…");
            // v68.33: 地面多帧时序截尾均值平面 (默认开); 关或
            // 帧数不足回参考帧冻结。
            let t_gnd = std::time::Instant::now();
            let ground_planes = if opt.ground_denoise {
                ground_temporal_planes(src, store, &acc.plans, p_mask, w, h, opt)?
            } else {
                None
            };
            t_ground += t_gnd.elapsed().as_secs_f64();
            let use_denoise = ground_planes.is_some();
            if use_denoise {
                sum.push_str(&format!("地面时序合成: {} 帧截尾均值\n", acc.plans.len()));
            }
            let t_bf = std::time::Instant::now();
            if !use_denoise {
                src.begin_frame(0)?;
            }
            t_decode += t_bf.elapsed().as_secs_f64();
            let comp_res = (|| -> LRes<()> {
                for y0 in (0..h).step_by(BAND_READ as usize) {
                    let y1 = (y0 + BAND_READ).min(h);
                    let rows = y1 - y0;
                    let bn = (rows * w) as usize;
                    let (mut b_r, mut b_g, mut b_b) = (Vec::new(), Vec::new(), Vec::new());
                    if !use_denoise {
                        b_r = vec![0f32; bn];
                        b_g = vec![0f32; bn];
                        b_b = vec![0f32; bn];
                        src.read_band(y0, y1, &mut b_r, &mut b_g, &mut b_b)?;
                    }
                    let mut i_r = posts::band_f(store, p_img[0], w, y0, rows)?;
                    let mut i_g = posts::band_f(store, p_img[1], w, y0, rows)?;
                    let mut i_b = posts::band_f(store, p_img[2], w, y0, rows)?;
                    let mk_b = posts::band_f(store, p_mask, w, y0, rows)?;
                    let cov_b = posts::band_b(store, acc.p_cov, w, y0, rows)?;
                    let (mut g_r, mut g_g, mut g_b) = (Vec::new(), Vec::new(), Vec::new());
                    if let Some(gp) = ground_planes {
                        g_r = posts::band_f(store, gp[0], w, y0, rows)?;
                        g_g = posts::band_f(store, gp[1], w, y0, rows)?;
                        g_b = posts::band_f(store, gp[2], w, y0, rows)?;
                    }
                    for j in 0..bn {
                        let mk = mk_b[j];
                        let cov_frac = cov_b[j] as f32 / 255.0;
                        if mk <= 0.0 || cov_frac * acc.valid as f32 <= 0.01 {
                            let (gr, gg, gb) = if use_denoise {
                                (g_r[j], g_g[j], g_b[j])
                            } else {
                                (b_r[j], b_g[j], b_b[j])
                            };
                            i_r[j] = gr;
                            i_g[j] = gg;
                            i_b[j] = gb;
                        } else if mk < 1.0 {
                            let (gr, gg, gb) = if use_denoise {
                                (g_r[j], g_g[j], g_b[j])
                            } else {
                                (b_r[j], b_g[j], b_b[j])
                            };
                            i_r[j] = mk * i_r[j] + (1.0 - mk) * gr;
                            i_g[j] = mk * i_g[j] + (1.0 - mk) * gg;
                            i_b[j] = mk * i_b[j] + (1.0 - mk) * gb;
                        }
                    }
                    store.write_band_f(p_img[0], y0, &i_r, rows)?;
                    store.write_band_f(p_img[1], y0, &i_g, rows)?;
                    store.write_band_f(p_img[2], y0, &i_b, rows)?;
                }
                Ok(())
            })();
            if !use_denoise {
                src.end_frame();
            }
            comp_res?;
            if let Some(gp) = ground_planes {
                for c in 0..3 {
                    store.free_plane(gp[c]);
                }
            }
        }
        p_exempt = p_mask;
        if acc.p_cov >= 0 {
            store.free_plane(acc.p_cov);
            acc.p_cov = -1;
        }
    } else {
        if acc.p_cov >= 0 {
            store.free_plane(acc.p_cov);
            acc.p_cov = -1;
        }
        // 去光污染 (纯天空 / 流星): 轻 = 粗网格拉平; 标准/强 = 平滑背景减除,
        // 同时压低天光、中和偏色。
        if opt.remove_gradient && opt.sky_flatten {
            report(prog, acc.valid, n, "正在拉平背景…");
            let t_fl = std::time::Instant::now();
            flat_corr = posts::flatten_background_coarse_s(store, p_img, None, w, h)?;
            let deepsky_glow = std::env::var("SF_DEEPSKY_GLOW").map(|v| v == "1").unwrap_or(false);
            if opt.gradient_level >= 1 && (!opt.deepsky || deepsky_glow) {
                let (amount, keep) = if opt.gradient_level >= 2 { (0.95, 0.55) } else { (0.65, 0.75) };
                r.sky_keep = posts::flatten_sky_glow_s(store, p_img, w, h, amount, keep)?;
            }
            t_flat += t_fl.elapsed().as_secs_f64();
            r.flatten_max_corr = flat_corr;
        }
        if opt.bg_extract {
            report(prog, acc.valid, n, "正在提取背景梯度…");
            let d = posts::bg_extract_s(store, p_img, -1, w, h)?;
            r.bg_extract_requested = true;
            r.bg_extract_effective = d.effective;
            r.bg_extract_diag = d.to_diag_string();
        }
        dump_stage_s(store, p_img, w, h, "3_flat");
        if opt.mw_enhance != MW_OFF {
            report(prog, acc.valid, n, "正在增强银河…");
            let gains = if opt.mw_enhance >= 2 {
                opt.mw_strong_gains
            } else {
                posts::MW_GAINS_STD
            };
            let t_mwv = std::time::Instant::now();
            posts::enhance_milky_way_s(
                store,
                p_img,
                w,
                h,
                opt.mw_enhance,
                gains,
                p_protect,
                -1,
                bg_lum,
                par_threads(opt),
                p_fg_post,
            )?;
            t_mw += t_mwv.elapsed().as_secs_f64();
        }
        dump_stage_s(store, p_img, w, h, "4_mw");
    }

    // v3.1.4: 堆栈域多尺度色度管理 — 相位顺序经 run314/314c 实测
    // 定位: 必须排在全部会逐通道重写背景的阶段之后。purity 的逐
    // 通道 median3+gauss(σ1.2) 混合与银河增强的逐通道背景层带通
    // 重建都会把独立处理的色度重新写回背景 (收缩排其前时成品
    // 色度高频 σ 仅降 31~35%, 排全部阶段后与成品域模拟一致)。
    // 星核重建在此前完成 (核区另有保护掩膜, 重建颜色不被拉偏)。
    // 地景模式: 地面像素 (天空掩膜 <=0) 豁免, 冻结地面保持参考
    // 帧原样; 天空部分在合成后统一治理。
    // SF_NO_CHROMA_STACK=1: 验收 A/B 诊断开关 — 跳过堆栈域色度收缩。
    if opt.chroma_manage && opt.chroma_stack && std::env::var("SF_NO_CHROMA_STACK").is_err() {
        let dump_dir = std::env::var("SF_CHROMA_DUMP").ok();
        if let Some(dir) = &dump_dir {
            for (c, nm) in ["r", "g", "b"].iter().enumerate() {
                let mut f = std::fs::File::create(format!("{}/pre{}.f32", dir, nm)).map_err(|e| e.to_string())?;
                for y0 in (0..h).step_by(512) {
                    let rows = (y0 + 512).min(h) - y0;
                    let band = posts::band_f(store, p_img[c], w, y0, rows)?;
                    use std::io::Write;
                    let bytes = unsafe {
                        std::slice::from_raw_parts(band.as_ptr() as *const u8, band.len() * 4)
                    };
                    f.write_all(bytes).map_err(|e| e.to_string())?;
                }
            }
        }
        let t_ch = std::time::Instant::now();
        report(prog, acc.valid, n, "正在做彩噪抑制…");
        let cs = posts::chroma_manage_s(store, p_img, &ref_stars_g, w, h, p_exempt, par_threads(opt), opt.chroma_nr)?;
        t_chroma += t_ch.elapsed().as_secs_f64();
        r.chroma_managed_px = cs.adjusted_px;
        if let Some(dir) = &dump_dir {
            for (c, nm) in ["r", "g", "b"].iter().enumerate() {
                let mut f = std::fs::File::create(format!("{}/post{}.f32", dir, nm)).map_err(|e| e.to_string())?;
                for y0 in (0..h).step_by(512) {
                    let rows = (y0 + 512).min(h) - y0;
                    let band = posts::band_f(store, p_img[c], w, y0, rows)?;
                    use std::io::Write;
                    let bytes = unsafe {
                        std::slice::from_raw_parts(band.as_ptr() as *const u8, band.len() * 4)
                    };
                    f.write_all(bytes).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    if p_exempt >= 0 {
        store.free_plane(p_exempt);
    }
    dump_stage_s(store, p_img, w, h, "5_chroma");

    // 修复 #2 / 彩点抑制 / 星点圆化: 见 linear_cleanup_phase
    linear_cleanup_phase(
        store, opt, prog, p_img, p_protect, n, w, h, r,
        &mut t_spike,
    )?;
    dump_stage_s(store, p_img, w, h, "6_cleanup");
    store.free_plane(p_protect);
    p_protect = -1;
    let _ = p_protect;

    // ---- 16 位线性导出快照 + 末端调性 ----
    let p_argb = tone_phase(p_silhouette, p_fg_sky, store, p_img, opt, prog, n, w, h, r, &mut t_export, &mut t_tone)?;
    r.argb_plane = p_argb;
    if !trails.is_empty() {
        r.trail_patch = build_trail_patch(store, p_img, p_argb, &trails, opt, prog, n, w, h, r)?;
        r.trails = trails
            .iter()
            .map(|t| {
                let (head, head_ratio) = satellite::head_direction(t, w, h);
                TrailInfo {
                    craft: t.craft,
                    why: t.why.to_string(),
                    name: frame_name(t.frame as i32, opt),
                    len: t.len(),
                    frame: t.frame,
                    p0: t.p0,
                    p1: t.p1,
                    head,
                    head_ratio,
                }
            })
            .collect();
    }

    // v3.1.7 小修④: phase_timing 引擎口径在此定格 (自检在其后
    // 运行, 其耗时不得并入后期/总计 —— SELFCHECK_SPEC §2.10;
    // run15 摘要总计 328.2s 含自检 11.5s 即此偏差)。本改动只动
    // 计时记账, 不触任何数值路径 (等值由五平面逐字节一致证明)。
    let phase_post_frozen = t_post_start.elapsed().as_secs_f64();
    let phase_total_frozen = t_start.elapsed().as_secs_f64();

    // ---- v3.1.6 线三: 应用内自检 (已拆为 selfcheck_phase, 见上) ----
    report(prog, n, n, "正在做质量自检…");
    selfcheck_phase(
        opt,
        landscape,
        r,
        store,
        p_img,
        p_argb,
        &ref_stars_g,
        w,
        h,
        acc.valid,
        [
            t_decode + decode_passes,
            t_detect,
            t_align,
            (t_accum_span - decode_passes).max(0.0) + t_fusion,
            t_post_start.elapsed().as_secs_f64(),
            t_mw,
            t_chroma,
            t_recon,
        ],
    );
    for c in 0..3 {
        store.free_plane(p_img[c]);
    }

    // ---- 摘要 ----
    summary_phase(
        sum, opt, landscape, &infos, &acc, &changed, flat_corr, r, store, &failed_indices,
    );

    // v3.1.4-diag 计时结算 (只读): accum 扣两趟内解码、加流星融合;
    // post 为融合后整段墙钟 (含 mw/chroma/recon 子项与调性渲染)。
    r.phase_decode = t_decode + decode_passes;
    r.phase_detect = t_detect;
    r.phase_align = t_align;
    r.phase_accum = (t_accum_span - decode_passes).max(0.0) + t_fusion;
    r.phase_accum_pass = (t_accum_span - decode_passes).max(0.0);
    r.phase_fuse_bg = t_f_bg;
    r.phase_fuse_main = t_f_main;
    r.phase_fuse_weak = t_f_weak;
    // v3.1.7 小修④: 用自检前定格值 (见上方定格点), 不再自检后读表
    r.phase_post = phase_post_frozen;
    r.phase_mw = t_mw;
    r.phase_chroma = t_chroma;
    r.phase_recon = t_recon;
    r.phase_purity = t_purity;
    r.phase_flat = t_flat;
    r.phase_spike = t_spike;
    r.phase_tone = t_tone;
    r.phase_ground = t_ground;
    r.phase_export = t_export;
    // v3.1.7 小修④: 总计同为引擎口径 (自检前定格)
    r.phase_total = phase_total_frozen;
    r.frames = infos;
    Ok(())
}
