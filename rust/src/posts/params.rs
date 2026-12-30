//! 命名参数结构: posts 子模块全部 SF_* 环境开关的单一读取点
//! (审计 Phase3-2 第5项)。原 posts.rs 95 个开关散读于约 110 处,
//! 现收敛为按职责分组的 struct; env 名只在本文件出现, 其余
//! 子模块零 std::env::var 直读。
//!
//! 语义保真约定 (逐字节等值前提):
//! - from_env() 每次入口现读、不缓存: env 是进程级 IPC 通道
//!   (job.rs 把 spec 键 set_var 透传、linear.rs 把 SPCC 增益
//!   set_var 后调 tone), 缓存会跨任务串值。
//! - 数值字段为 Option<T> = 「显式设置且可解析」; None 时调用方
//!   用原默认表达式 unwrap_or(..)。存在性语义 (原 is_ok/is_err
//!   影响逻辑的 SF_TONE_SAT/SF_PURITY_STRENGTH/SF_LC_GAIN/
//!   SF_DS_ASINH_B/SF_DS_BG_SUB) 由 Option 是否 Some 表达,
//!   与原「设置了但不可解析」的区别: 原 is_ok 对不可解析值也
//!   为真, 本结构 Some 仅当可解析。唯一受影响路径是用户显式
//!   给垃圾值 (如 SF_TONE_SAT=abc): 原行为禁用 sat 收敛且
//!   sat 取默认, 新行为 sat 收敛照常。垃圾值非支持口径,
//!   REPORT 明示。
//! - 解析细节逐字段保留原读点口径: DS_BG_SUB/HP_CAP/ASINH_B/S
//!   与 BP_DILATE 原 trim 后解析, 其余不 trim;
//!   CHROMA_EXEMPT_THR 原 filter(is_finite)。
//! - v70 统一两处死默认 (按现状实际值, 输出不变):
//!   SF_DS_ASINH_B 单一基数默认 21 (DS_ASINH_B_DEFAULT);
//!   tone 亮天空 +2 为 v68.46 标定偏移 (DS_ASINH_B_BRIGHT_OFFSET),
//!   env 显式给值时两读点同用该值、不加偏移, 与统一前逐字节相同。
//!   SF_DS_PXBOOST 单一默认 0 (DS_PXBOOST_DEFAULT): 统一前门控
//!   默认 0.2 只决定进 ds_grain_strip、施加默认 0 不产生像素
//!   增量, 统一为 0 后 grain=0 时跳过整 strip, 输出逐字节相同。
//!
//! 开关分类与标定来源见 v6860-audit-posts/INVENTORY.md §1。

fn env_raw(name: &str) -> Option<String> {
    std::env::var(name).ok()
}
fn env_f64(name: &str) -> Option<f64> {
    env_raw(name).and_then(|v| v.parse::<f64>().ok())
}
fn env_f64_trim(name: &str) -> Option<f64> {
    env_raw(name).and_then(|v| v.trim().parse::<f64>().ok())
}
fn env_f32(name: &str) -> Option<f32> {
    env_raw(name).and_then(|v| v.parse::<f32>().ok())
}
fn env_i32(name: &str) -> Option<i32> {
    env_raw(name).and_then(|v| v.parse::<i32>().ok())
}
fn env_i32_trim(name: &str) -> Option<i32> {
    env_raw(name).and_then(|v| v.trim().parse::<i32>().ok())
}
/// 原 `.map(|v| v != "0").unwrap_or(true)`: 未设或非 "0" 为开。
fn env_on_unless_zero(name: &str) -> bool {
    env_raw(name).map(|v| v != "0").unwrap_or(true)
}
/// 原 `.map(|v| v == "1").unwrap_or(false)`。
fn env_on_if_one(name: &str) -> bool {
    env_raw(name).map(|v| v == "1").unwrap_or(false)
}
/// 原 `.map(|v| v == "0").unwrap_or(false)`。
fn env_off_if_zero(name: &str) -> bool {
    env_raw(name).map(|v| v == "0").unwrap_or(false)
}
/// 原 `.is_ok()`: 存在即真 (值内容无关)。
fn env_present(name: &str) -> bool {
    std::env::var(name).is_ok()
}

/// 深空纹理保全分项 (原 ds_tex_part("SF_DS_TEX_*") 字符串名)。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DsTexPart {
    Flat,
    Mw,
    Purity,
    Sat,
}

/// 深空档参数 (tone_deepsky + ds_tex 家族 + 背景扣除/穹顶/grain)。
#[derive(Clone, Debug)]
pub struct DsParams {
    /// SF_TONE_DEEPSKY=1 (spec tone_deepsky 透传, 生产通道)。
    pub tone_deepsky: bool,
    /// SF_DS_TEX 非 "0" (spec ds_tex 透传); 实际生效还需 tone_deepsky。
    pub tex_raw: bool,
    pub tex_flat_raw: bool,
    pub tex_mw_raw: bool,
    pub tex_purity_raw: bool,
    pub tex_sat_raw: bool,
    /// SF_DS_BG_SUB 显式 k (spec ds_bg_sub); None=自适应公式。
    pub bg_sub: Option<f64>,
    /// SF_DS_BG_HP_CAP 颗粒预算 (默认 7.6, M42/Siril hp 标定)。
    pub bg_hp_cap: Option<f64>,
    /// SF_DS_ASINH_B (单一基数默认 21, tone 亮天空 +2 标定偏移)。
    pub asinh_b: Option<f64>,
    /// SF_DS_ASINH_S (默认 0.21)。
    pub asinh_s: Option<f64>,
    /// SF_DS_BRIGHT=0/1 强制; None=rel_pre<0.04 自动门。
    pub bright_override: Option<bool>,
    /// SF_DS_DOME=0 全关穹顶再平衡。
    pub dome_off: bool,
    /// SF_DS_DOME_G 强制穹顶因子 (消融)。
    pub dome_g: Option<f64>,
    /// SF_DS_TEX_FLAT_SCALE 拉平量 (None=穹顶/亮公式)。
    pub tex_flat_scale: Option<f64>,
    /// SF_DS_TEX_PURITY_CAP (默认亮 0.15/暗 0.6)。
    pub tex_purity_cap: Option<f32>,
    /// SF_DS_TEX_MW_SHRINK (默认亮 0/暗 0.25)。
    pub tex_mw_shrink: Option<f32>,
    /// SF_DS_TEX_SAT_K 饱和收敛系数 (默认 1.0)。
    pub tex_sat_k: Option<f64>,
    /// SF_DS_GRAIN 中频收缩 (默认暗 0.38/亮 0.5*g)。
    pub grain: Option<f32>,
    pub grain_t0: Option<f32>,
    pub grain_t1: Option<f32>,
    /// SF_DS_PXBOOST (单一默认 0, 门控与施加同值, 见文件头)。
    pub pxboost: Option<f32>,
}

impl DsParams {
    pub fn from_env() -> Self {
        DsParams {
            tone_deepsky: env_on_if_one("SF_TONE_DEEPSKY"),
            tex_raw: env_on_unless_zero("SF_DS_TEX"),
            tex_flat_raw: env_on_unless_zero("SF_DS_TEX_FLAT"),
            tex_mw_raw: env_on_unless_zero("SF_DS_TEX_MW"),
            tex_purity_raw: env_on_unless_zero("SF_DS_TEX_PURITY"),
            tex_sat_raw: env_on_unless_zero("SF_DS_TEX_SAT"),
            bg_sub: env_f64_trim("SF_DS_BG_SUB"),
            bg_hp_cap: env_f64_trim("SF_DS_BG_HP_CAP"),
            asinh_b: env_f64_trim("SF_DS_ASINH_B"),
            asinh_s: env_f64_trim("SF_DS_ASINH_S"),
            bright_override: match env_raw("SF_DS_BRIGHT").as_deref() {
                Some("0") => Some(false),
                Some("1") => Some(true),
                _ => None,
            },
            dome_off: env_off_if_zero("SF_DS_DOME"),
            dome_g: env_f64("SF_DS_DOME_G"),
            tex_flat_scale: env_f64("SF_DS_TEX_FLAT_SCALE"),
            tex_purity_cap: env_f32("SF_DS_TEX_PURITY_CAP"),
            tex_mw_shrink: env_f32("SF_DS_TEX_MW_SHRINK"),
            tex_sat_k: env_f64("SF_DS_TEX_SAT_K"),
            grain: env_f32("SF_DS_GRAIN"),
            grain_t0: env_f32("SF_DS_GRAIN_T0"),
            grain_t1: env_f32("SF_DS_GRAIN_T1"),
            pxboost: env_f32("SF_DS_PXBOOST"),
        }
    }
    /// 原 ds_tex(): 深空档且 SF_DS_TEX 非 "0"。
    pub fn tex_enabled(&self) -> bool {
        self.tone_deepsky && self.tex_raw
    }
    /// 原 ds_tex_part(name)。
    pub fn tex_part(&self, part: DsTexPart) -> bool {
        self.tex_enabled()
            && match part {
                DsTexPart::Flat => self.tex_flat_raw,
                DsTexPart::Mw => self.tex_mw_raw,
                DsTexPart::Purity => self.tex_purity_raw,
                DsTexPart::Sat => self.tex_sat_raw,
            }
    }
}

/// SF_DS_ASINH_B 单一基数默认 (v70 统一死默认, 现状实际值)。
pub const DS_ASINH_B_DEFAULT: f64 = 21.0;
/// tone 亮天空 asinh B 标定偏移 (v68.46, 非第二默认)。
pub const DS_ASINH_B_BRIGHT_OFFSET: f64 = 2.0;
/// SF_DS_PXBOOST 单一默认 (v70 统一死默认, 现状实际施加值)。
pub const DS_PXBOOST_DEFAULT: f32 = 0.0;

/// asinh B 有效值: env 显式值两读点同用; 未设时基数默认,
/// tone 亮天空加标定偏移。bright=false 即 ds_bg_sub_k 读点。
pub fn ds_asinh_b_eff(env: Option<f64>, bright: bool) -> f64 {
    match env {
        Some(b) => b,
        None => DS_ASINH_B_DEFAULT + if bright { DS_ASINH_B_BRIGHT_OFFSET } else { 0.0 },
    }
}

/// pxboost 有效值: 门控与施加共用单一默认。
pub fn ds_pxboost_eff(env: Option<f32>) -> f32 {
    env.unwrap_or(DS_PXBOOST_DEFAULT).clamp(0.0, 1.0)
}

/// 调性参数 (tone_map16_k / tone_strip / 成品域修正)。
#[derive(Clone, Debug)]
pub struct ToneParams {
    /// SF_TONE_SAT (默认深空 1.18/普通 1.12; Some 禁用 sat 收敛)。
    pub sat: Option<f64>,
    /// SF_TONE_SAT_FG=1 饱和回补全图 (默认天空限定)。
    pub sat_fg: bool,
    /// SF_TONE_DISP 两侧背景锚 (默认深空 62/普通 70)。
    pub disp: Option<f64>,
    pub disp_fg: Option<f64>,
    /// SF_TONE_BP 两侧黑点 (默认 sky 深空 0.03/普通 0.12, fg 0.03)。
    pub bp: Option<f64>,
    pub bp_sky: Option<f64>,
    pub bp_fg: Option<f64>,
    /// SF_TONE_PE 枢轴指数倍率 (默认深空 1.55/普通 1.25)。
    pub pe: Option<f64>,
    pub pe_fg: Option<f64>,
    /// SF_TONE_NEUT 色比中性化强度 (默认 1.0, =0 回 v68.27)。
    pub neut: Option<f64>,
    pub ratio_r: Option<f64>,
    pub ratio_b: Option<f64>,
    /// SF_TONE_GAIN_FG 非 "0" (默认开)。
    pub gain_fg: bool,
    /// SF_LC_NEG_FG 非 "0" (默认开, LC 负向天空限定)。
    pub lc_neg_fg: bool,
    /// SF_LC_GAIN (默认亮 0.45/深空 1.4/普通 1.6; Some 禁用穹顶门)。
    pub lc_gain: Option<f64>,
    pub lc_cap_hi: Option<f64>,
    pub lc_cap_lo: Option<f64>,
    /// SF_LC_YCAP LC 模糊前亮度钳制 (med+cap 显示级, 默认 16, <=0 关):
    /// 亮核心不进 blur256 摊成方形台座 (M42 亮小方框修复)。
    pub lc_ycap: Option<f64>,
    /// SF_TONE_UNSHARP (默认 0.30)。
    pub unsharp: Option<f32>,
    pub unsharp_lum: bool,
    pub unsharp_under: Option<f32>,
    /// SF_TONE_HIDESAT (默认 1.0)。
    pub hidesat: Option<f32>,
    /// SF_TONE_PURPLE_DESAT (默认 1.0)。
    pub purple_desat: Option<f32>,
    /// SF_TONE_PURPLE_CAP exc 封顶 (默认 8, <=0 关)。
    pub purple_cap: Option<f32>,
    /// SF_FG_DESAT 前景近黑去紫 (默认 0.2, =1 关)。
    pub fg_desat: Option<f64>,
    /// SF_SPCC_GAIN_R/B (spec spcc_gain + linear 解算内部通道, 默认 1)。
    pub spcc_gain_r: Option<f64>,
    pub spcc_gain_b: Option<f64>,
    /// SF_SPCC_DISP_COMP (默认 0.5)。
    pub spcc_disp_comp: Option<f64>,
    /// SF_JPG_NEUT (spec jpg_neut 透传, 默认 0.6)。
    pub jpg_neut: Option<f64>,
    /// SF_TONE_DUMP=<dir> 调性落盘诊断 (默认关)。
    pub dump_dir: Option<String>,
}

impl ToneParams {
    pub fn from_env() -> Self {
        ToneParams {
            sat: env_f64("SF_TONE_SAT"),
            sat_fg: env_on_if_one("SF_TONE_SAT_FG"),
            disp: env_f64("SF_TONE_DISP"),
            disp_fg: env_f64("SF_TONE_DISP_FG"),
            bp: env_f64("SF_TONE_BP"),
            bp_sky: env_f64("SF_TONE_BP_SKY"),
            bp_fg: env_f64("SF_TONE_BP_FG"),
            pe: env_f64("SF_TONE_PE"),
            pe_fg: env_f64("SF_TONE_PE_FG"),
            neut: env_f64("SF_TONE_NEUT"),
            ratio_r: env_f64("SF_TONE_RATIO_R"),
            ratio_b: env_f64("SF_TONE_RATIO_B"),
            gain_fg: env_on_unless_zero("SF_TONE_GAIN_FG"),
            lc_neg_fg: env_on_unless_zero("SF_LC_NEG_FG"),
            lc_gain: env_f64("SF_LC_GAIN"),
            lc_cap_hi: env_f64("SF_LC_CAP_HI"),
            lc_cap_lo: env_f64("SF_LC_CAP_LO"),
            lc_ycap: env_f64("SF_LC_YCAP"),
            unsharp: env_f32("SF_TONE_UNSHARP"),
            unsharp_lum: env_on_unless_zero("SF_TONE_UNSHARP_LUM"),
            unsharp_under: env_f32("SF_TONE_UNSHARP_UNDER"),
            hidesat: env_f32("SF_TONE_HIDESAT"),
            purple_desat: env_f32("SF_TONE_PURPLE_DESAT"),
            purple_cap: env_f32("SF_TONE_PURPLE_CAP"),
            fg_desat: env_f64("SF_FG_DESAT"),
            spcc_gain_r: env_f64("SF_SPCC_GAIN_R"),
            spcc_gain_b: env_f64("SF_SPCC_GAIN_B"),
            spcc_disp_comp: env_f64("SF_SPCC_DISP_COMP"),
            jpg_neut: env_f64("SF_JPG_NEUT"),
            dump_dir: env_raw("SF_TONE_DUMP"),
        }
    }
}

/// purity 背景平滑参数 (B-08/B-09 落点)。
#[derive(Clone, Debug)]
pub struct PurityParams {
    /// SF_PURITY_MF 非 "0" (默认开, =0 回 v68.32)。
    pub mf_on: bool,
    /// SF_PURITY_MF_SIGMA 核宽 (默认 gs(1.2))。
    pub mf_sigma: Option<f64>,
    /// SF_PURITY_MF_FEATHER 羽化半径 (默认 gsi(1))。
    pub mf_feather: Option<i32>,
    pub mf_t0: Option<f32>,
    pub mf_t1: Option<f32>,
    /// SF_PURITY_MF_GAIN 门增益 (默认 1.5 硬截断, B-09)。
    pub mf_gain: Option<f32>,
    pub k0: Option<f32>,
    pub k1: Option<f32>,
    /// SF_PURITY_STRENGTH (Some 禁用 ds cap)。
    pub strength: Option<f32>,
    /// SF_PURITY_DETAIL 非 "0" (默认开)。
    pub detail_on: bool,
    pub detail_fg_on: bool,
    pub tex0: Option<f32>,
    pub tex1: Option<f32>,
    pub tex_max: Option<f32>,
    pub tau: Option<f32>,
    pub alpha: Option<f32>,
    /// SF_PURITY_GLOBAL=1: B-08/B-09 行为变更总开关 (默认关 =
    /// 现行逐条带 MAD + 固定 σ1.2 + 1.5 硬截断逐字节不变)。
    /// 开 = 全局噪声估计 + FWHM 自适应核宽 (调用方给 fwhm 时)
    /// + smoothstep 软截断。见 purity.rs 与 REPORT 对照数字。
    pub global_noise: bool,
}

impl PurityParams {
    pub fn from_env() -> Self {
        PurityParams {
            mf_on: env_on_unless_zero("SF_PURITY_MF"),
            mf_sigma: env_f64("SF_PURITY_MF_SIGMA"),
            mf_feather: env_i32("SF_PURITY_MF_FEATHER"),
            mf_t0: env_f32("SF_PURITY_MF_T0"),
            mf_t1: env_f32("SF_PURITY_MF_T1"),
            mf_gain: env_f32("SF_PURITY_MF_GAIN"),
            k0: env_f32("SF_PURITY_K0"),
            k1: env_f32("SF_PURITY_K1"),
            strength: env_f32("SF_PURITY_STRENGTH"),
            detail_on: env_on_unless_zero("SF_PURITY_DETAIL"),
            detail_fg_on: env_on_unless_zero("SF_PURITY_DETAIL_FG"),
            tex0: env_f32("SF_PURITY_TEX0"),
            tex1: env_f32("SF_PURITY_TEX1"),
            tex_max: env_f32("SF_PURITY_TEX_MAX"),
            tau: env_f32("SF_PURITY_TAU"),
            alpha: env_f32("SF_PURITY_ALPHA"),
            global_noise: env_on_if_one("SF_PURITY_GLOBAL"),
        }
    }
}

/// 银河增强 MW 参数 (诊断开关最密集区)。
#[derive(Clone, Debug)]
pub struct MwParams {
    pub gain_scale: Option<f32>,
    pub shrink_scale: Option<f32>,
    /// SF_MW_WIDE_CAP MW 宽带 (s3/s4) 基底钳制 (bg_lum 倍数, 默认 4, <=0 关):
    /// 亮核心不经 r108/r324 盒模糊摊成方形台座 (M42 亮小方框修复)。
    pub wide_cap: Option<f32>,
    /// SF_MW_WIDE_GAIN_SCALE 宽带 (s3/s4, gains[2..]) 增益超出1部分缩放 (默认1)。
    pub wide_gain_scale: Option<f32>,
    /// SF_MW_FLOOR 输出下限比例 (默认 0.6, =0 关)。
    pub floor: Option<f32>,
    /// SF_F2D 地板 δ 倍率 (默认 0.015)。
    pub f2d: Option<f64>,
    pub f2_radius: Option<i32>,
    pub sect_grid: Option<i32>,
    pub halo_d: Option<i32>,
    pub bp_dilate: Option<i32>,
    /// 以下存在即生效的诊断开关 (原 is_ok 语义)。
    pub no_f2: bool,
    pub no_sectfloor: bool,
    /// SF_F1 存在即开 F1 试验 (默认关, 实测无改善)。
    pub f1: bool,
    pub no_f1: bool,
    /// SF_NO_A1 (spec diag_no_a1 透传, 生产诊断通道)。
    pub no_a1: bool,
    pub no_decouple: bool,
    pub no_bp_decouple: bool,
    pub bp_outblend: bool,
    pub det_plain: bool,
    pub bp_plain: bool,
}

impl MwParams {
    pub fn from_env() -> Self {
        MwParams {
            gain_scale: env_f32("SF_MW_GAIN_SCALE"),
            shrink_scale: env_f32("SF_MW_SHRINK_SCALE"),
            wide_cap: env_f32("SF_MW_WIDE_CAP"),
            wide_gain_scale: env_f32("SF_MW_WIDE_GAIN_SCALE"),
            floor: env_f32("SF_MW_FLOOR"),
            f2d: env_f64("SF_F2D"),
            f2_radius: env_i32("SF_F2R"),
            sect_grid: env_i32("SF_SECTG"),
            halo_d: env_i32("SF_HALO_D"),
            bp_dilate: env_i32_trim("SF_BP_DILATE"),
            no_f2: env_present("SF_NO_F2"),
            no_sectfloor: env_present("SF_NO_SECTFLOOR"),
            f1: env_present("SF_F1"),
            no_f1: env_present("SF_NO_F1"),
            no_a1: env_present("SF_NO_A1"),
            no_decouple: env_present("SF_NO_DECOUPLE"),
            no_bp_decouple: env_present("SF_NO_BP_DECOUPLE"),
            bp_outblend: env_present("SF_BP_OUTBLEND"),
            det_plain: env_present("SF_DET_PLAIN"),
            bp_plain: env_present("SF_BP_PLAIN"),
        }
    }
}

/// 色度金字塔/平滑参数。
#[derive(Clone, Debug)]
pub struct ChromaParams {
    /// SF_CHROMA_GAINS="g0,g1,g2,g3,g4" 增益表覆盖 (原始串)。
    pub gains_raw: Option<String>,
    /// SF_CHROMA_EXEMPT_THR (默认 mask_v2 开 0.05/关 0)。
    pub exempt_thr: Option<f32>,
    /// SF_CHROMA_SMOOTH_AMT (默认 1.0)。
    pub smooth_amt: Option<f32>,
}

impl ChromaParams {
    pub fn from_env() -> Self {
        ChromaParams {
            gains_raw: env_raw("SF_CHROMA_GAINS"),
            exempt_thr: env_f32("SF_CHROMA_EXEMPT_THR").filter(|v| v.is_finite()),
            smooth_amt: env_f32("SF_CHROMA_SMOOTH_AMT"),
        }
    }
}

/// 其余: 流星/边缘修复/拉平/调试。
#[derive(Clone, Debug)]
pub struct MiscParams {
    /// SF_METEOR_EDGE_PX 边缘带不注入 (默认 48)。
    pub meteor_edge_px: Option<i32>,
    /// SF_EDGE_REPAIR=0 关低覆盖边缘色度修复。
    pub edge_repair_off: bool,
    /// SF_FLAT_LEGACY=1 旧激进拉平。
    pub flat_legacy: bool,
    /// SF_GRAD_AMT 梯度校正量 (默认 0.5)。
    pub grad_amt: Option<f64>,
    /// SF_DEBUG 存在即开 eprintln 诊断 (15 处)。
    pub debug: bool,
}

impl MiscParams {
    pub fn from_env() -> Self {
        MiscParams {
            meteor_edge_px: env_i32("SF_METEOR_EDGE_PX"),
            edge_repair_off: env_off_if_zero("SF_EDGE_REPAIR"),
            flat_legacy: env_on_if_one("SF_FLAT_LEGACY"),
            grad_amt: env_f64("SF_GRAD_AMT"),
            debug: env_present("SF_DEBUG"),
        }
    }
}

/// 全部 posts 参数 (入口现读一次, strip 闭包捕获字段)。
/// 原逐 strip 重读 env 的读点 (MW band_fn/tone_strip 内) 改
/// 入口读一次: job 运行期间 env 不变 (SPCC set_var 在 tone
/// 入口之前), 故逐字节等值; 前提见 REPORT。
#[derive(Clone, Debug)]
pub struct PostParams {
    pub ds: DsParams,
    pub tone: ToneParams,
    pub purity: PurityParams,
    pub mw: MwParams,
    pub chroma: ChromaParams,
    pub misc: MiscParams,
}

impl PostParams {
    pub fn from_env() -> Self {
        PostParams {
            ds: DsParams::from_env(),
            tone: ToneParams::from_env(),
            purity: PurityParams::from_env(),
            mw: MwParams::from_env(),
            chroma: ChromaParams::from_env(),
            misc: MiscParams::from_env(),
        }
    }
}
