//! 累加器、带处理、sigma 裁剪与检查点桥接。

use super::*;

// ================= 累加器与带处理 =================

pub(super) const FEATHER_PX: f32 = 64.0;
pub(super) const BAND_READ: i32 = 256;
pub(super) const BAND_DET: i32 = 64;
pub(super) const BAND_A: i32 = crate::linear_checkpoint::PASS_A_MIN_TAIL_ROWS;
pub(super) const CLIP_SIGMA: f32 = 2.5;
/// v68.36: SF_CLIP_SIGMA 扫描旋钮 (默认 2.5 逐字节不变)。
pub(super) fn clip_sigma() -> f32 {
    static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("SF_CLIP_SIGMA")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(CLIP_SIGMA)
    })
}
pub(super) const CLIP_MIN_KEPT: i32 = 3;
pub(super) const CLIP_FLOOR_FRAC: f64 = 0.13;
pub(super) const TEMP_BYTES_PER_PIXEL: i64 = 64;

pub(super) struct LAccum {
    pub(super) p_sum_r: i32,
    pub(super) p_sum_g: i32,
    pub(super) p_sum_b: i32,
    pub(super) p_sum_w: i32,
    pub(super) p_sum_sq: i32,
    pub(super) p_max_r: i32,
    pub(super) p_max_g: i32,
    pub(super) p_max_b: i32,
    pub(super) p_arg: i32, // 每像素 G 通道取得最大值的帧序号 (U16 平面, 钳到 65535; 流星轨迹归属用)
    pub(super) p_mean_r: i32,
    pub(super) p_mean_g: i32,
    pub(super) p_mean_b: i32,
    pub(super) p_sig: i32,
    pub(super) p_cov: i32,
    pub(super) p_fp_flag: i32,
    pub(super) noise_sig: f32,
    pub(super) valid: i32,
    pub(super) skipped: i32,
    pub(super) plans: Vec<LPlan>,
    pub(super) gated: bool,
    /// 紫色修复①: 剪影冻结因子平面 id, -1 = 无。
    pub(super) p_silhouette: i32,
    /// 部分冻结选区权重平面 id, -1 = 无 (不进检查点 journal;
    /// 开启时检查点已在上层禁用)。
    pub(super) p_partial: i32,
    pub(super) clip_applied: bool,
    /// v3.1.4: 色度校正格几何 (格数与格边长), 0 = 无校正。
    pub(super) chroma_gw: i32,
    pub(super) chroma_gh: i32,
    pub(super) chroma_cell: f64,
    /// v3.1.4-diag: 累加两趟内的解码耗时累计 (只读计时)。
    pub(super) decode_secs: f64,
}

#[derive(Clone)]
pub(super) struct CheckpointConfig {
    pub(super) dir: PathBuf,
    pub(super) fingerprint: String,
}

impl CheckpointConfig {
    pub(super) fn journal_path(&self) -> PathBuf {
        crate::linear_checkpoint_bundle::journal_path_in(&self.dir)
    }
}

/// Convert the live accumulator's complete plane/metadata map into the durable
/// journal representation. Pixel bytes are persisted by BandStore; this bridge
/// ensures the runtime LAccum and the journal use one explicit slot mapping.
pub(super) fn checkpoint_journal_from_accum(
    acc: &LAccum,
    phase: crate::linear_checkpoint::StackPhase,
    width: i32,
    height: i32,
    frame_count: i32,
    input_fingerprint: &str,
    pass_a_done: Vec<bool>,
    pass_b_done: Vec<bool>,
) -> LRes<crate::linear_checkpoint::LinearJournal> {
    use crate::linear_checkpoint::{plane_slot as slot, LinearJournal};
    if width <= 0 || height <= 0 || frame_count <= 0 || acc.valid < 0 || acc.skipped < 0
        || acc.valid.checked_add(acc.skipped) != Some(frame_count)
        || acc.plans.len() != acc.valid as usize {
        return Err("LAccum 检查点尺寸、帧统计或配准计划数量无效".into());
    }
    let mut plane_ids = [-1i32; 16];
    plane_ids[slot::SUM_R] = acc.p_sum_r;
    plane_ids[slot::SUM_G] = acc.p_sum_g;
    plane_ids[slot::SUM_B] = acc.p_sum_b;
    plane_ids[slot::SUM_W] = acc.p_sum_w;
    plane_ids[slot::SUM_SQ] = acc.p_sum_sq;
    plane_ids[slot::MAX_R] = acc.p_max_r;
    plane_ids[slot::MAX_G] = acc.p_max_g;
    plane_ids[slot::MAX_B] = acc.p_max_b;
    plane_ids[slot::ARG] = acc.p_arg;
    plane_ids[slot::MEAN_R] = acc.p_mean_r;
    plane_ids[slot::MEAN_G] = acc.p_mean_g;
    plane_ids[slot::MEAN_B] = acc.p_mean_b;
    plane_ids[slot::SIGMA] = acc.p_sig;
    plane_ids[slot::COVERAGE] = acc.p_cov;
    plane_ids[slot::FIXED_PATTERN_FLAG] = acc.p_fp_flag;
    plane_ids[slot::SILHOUETTE] = acc.p_silhouette;
    let journal = LinearJournal {
        phase,
        width: width as u32,
        height: height as u32,
        frame_count: frame_count as u32,
        pass_a_done,
        pass_b_done,
        input_fingerprint: input_fingerprint.to_string(),
        store_checkpoint_name: "pending.bandstore".into(),
        plan_checkpoint_name: "pending.plans".into(),
        plane_ids,
        valid_frames: acc.valid as u32,
        skipped_frames: acc.skipped as u32,
        clip_applied: acc.clip_applied,
        gated: acc.gated,
        noise_sigma: acc.noise_sig,
        chroma_gw: acc.chroma_gw,
        chroma_gh: acc.chroma_gh,
        chroma_cell: acc.chroma_cell,
    };
    journal.validate()?;
    Ok(journal)
}

/// Rebuild the runtime accumulator metadata around the restored BandStore.
/// Gate grids are derived caches and are intentionally rebuilt lazily from
/// gate_stars; decode timing is diagnostic-only and starts at zero after resume.
pub(super) fn restore_accum_from_bundle(
    bundle: crate::linear_checkpoint_bundle::RestoredLinearBundle,
) -> LRes<(BandStore, LAccum, crate::linear_checkpoint::LinearJournal)> {
    use crate::linear_checkpoint::{plane_slot as slot, StackPhase};
    let crate::linear_checkpoint_bundle::RestoredLinearBundle { journal, store, plans } = bundle;
    if journal.phase == StackPhase::Planned {
        return Err("规划阶段检查点没有可恢复的 LAccum".into());
    }
    if plans.len() != journal.valid_frames as usize
        || journal.valid_frames.checked_add(journal.skipped_frames) != Some(journal.frame_count) {
        return Err("恢复的 LAccum 帧统计与配准计划不一致".into());
    }
    for &id in &journal.plane_ids {
        if id >= 0 && !store.plane_is_allocated(id) {
            return Err("恢复的 LAccum 引用了未分配的 BandStore 平面".into());
        }
    }
    let p = &journal.plane_ids;
    let acc = LAccum {
        p_sum_r: p[slot::SUM_R], p_sum_g: p[slot::SUM_G],
        p_sum_b: p[slot::SUM_B], p_sum_w: p[slot::SUM_W],
        p_sum_sq: p[slot::SUM_SQ], p_max_r: p[slot::MAX_R],
        p_max_g: p[slot::MAX_G], p_max_b: p[slot::MAX_B],
        p_arg: p[slot::ARG], p_mean_r: p[slot::MEAN_R],
        p_mean_g: p[slot::MEAN_G], p_mean_b: p[slot::MEAN_B],
        p_sig: p[slot::SIGMA], p_cov: p[slot::COVERAGE],
        p_fp_flag: p[slot::FIXED_PATTERN_FLAG],
        noise_sig: journal.noise_sigma,
        valid: i32::try_from(journal.valid_frames).map_err(|_| "恢复帧数超出 i32")?,
        skipped: i32::try_from(journal.skipped_frames).map_err(|_| "跳过帧数超出 i32")?,
        plans, gated: journal.gated, p_silhouette: p[slot::SILHOUETTE], p_partial: -1,
        clip_applied: journal.clip_applied,
        chroma_gw: journal.chroma_gw, chroma_gh: journal.chroma_gh,
        chroma_cell: journal.chroma_cell, decode_secs: 0.0,
    };
    Ok((store, acc, journal))
}

/// Persist a generation directly from a live LAccum. This is the single
/// capture entry point for future Pass A/Pass B loop integration.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn save_accum_generation(
    dir: &std::path::Path,
    journal_path: &std::path::Path,
    store: &BandStore,
    acc: &LAccum,
    phase: crate::linear_checkpoint::StackPhase,
    width: i32,
    height: i32,
    frame_count: i32,
    input_fingerprint: &str,
    pass_a_done: Vec<bool>,
    pass_b_done: Vec<bool>,
    generation: &str,
) -> LRes<()> {
    let mut journal = checkpoint_journal_from_accum(
        acc, phase, width, height, frame_count, input_fingerprint,
        pass_a_done, pass_b_done,
    )?;
    crate::linear_checkpoint_bundle::save_generation(
        dir, journal_path, store, &mut journal, &acc.plans, generation,
    )
}

pub(super) fn new_band_store(opt: &LinOptions, w: i32, h: i32) -> LRes<BandStore> {
    let dir = opt.temp_dir.clone();
    let est = w as i64 * h as i64 * TEMP_BYTES_PER_PIXEL;
    if let Ok(meta) = std::fs::metadata(&dir) {
        let _ = meta;
    }
    // 可用空间预检 (fs2 不可用: 用 libc statvfs)
    let free = statvfs_free(&dir);
    if free > 0 && free < est {
        return Err(format!(
            "临时空间不足：本次堆栈约需 {} MB 临时空间，当前可用 {} MB。请清理一些空间后重试。",
            est >> 20,
            free >> 20
        ));
    }
    let run_id = format!(
        "{:x}{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        std::process::id()
    );
    BandStore::new(&dir, &run_id, w, h).map_err(|e| e)
}

pub(super) fn statvfs_available_bytes(blocks: u64, fragment_size: u64) -> i64 {
    blocks.saturating_mul(fragment_size).min(i64::MAX as u64) as i64
}

pub(crate) fn statvfs_free(dir: &std::path::Path) -> i64 {
    #[repr(C)]
    struct Statvfs {
        f_bsize: u64,
        f_frsize: u64,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_favail: u64,
        f_fsid: u64,
        f_flag: u64,
        f_namemax: u64,
        spare: [i32; 6],
    }
    extern "C" {
        fn statvfs(path: *const u8, buf: *mut Statvfs) -> i32;
    }
    let cpath = match std::ffi::CString::new(dir.to_string_lossy().as_bytes()) {
        Ok(c) => c,
        Err(_) => return 0,
    };
    let mut st = Statvfs {
        f_bsize: 0,
        f_frsize: 0,
        f_blocks: 0,
        f_bfree: 0,
        f_bavail: 0,
        f_files: 0,
        f_ffree: 0,
        f_favail: 0,
        f_fsid: 0,
        f_flag: 0,
        f_namemax: 0,
        spare: [0; 6],
    };
    let rc = unsafe { statvfs(cpath.as_ptr() as *const u8, &mut st) };
    if rc != 0 {
        return 0;
    }
    statvfs_available_bytes(st.f_bavail, st.f_frsize)
}

/// warp 在输出带 [y0,y1) 实际触及的源行范围 (沿带四边步长 32 采样 + 8px 裕量)。
pub(super) fn source_range(tf: &Transform, w: i32, h: i32, y0: i32, y1: i32) -> (i32, i32) {
    let mut mn = f64::MAX;
    let mut mx = f64::MIN;
    let upd = |v: f64, mn: &mut f64, mx: &mut f64| {
        if v < *mn {
            *mn = v;
        }
        if v > *mx {
            *mx = v;
        }
    };
    let mut x = 0;
    while x < w {
        let a = tf.map(x as f64, y0 as f64);
        let b = tf.map(x as f64, (y1 - 1) as f64);
        upd(a.1, &mut mn, &mut mx);
        upd(b.1, &mut mn, &mut mx);
        x += 32;
    }
    let a = tf.map((w - 1) as f64, y0 as f64);
    let b = tf.map((w - 1) as f64, (y1 - 1) as f64);
    upd(a.1, &mut mn, &mut mx);
    upd(b.1, &mut mn, &mut mx);
    let mut y = y0;
    while y < y1 {
        let c = tf.map(0.0, y as f64);
        let d = tf.map((w - 1) as f64, y as f64);
        upd(c.1, &mut mn, &mut mx);
        upd(d.1, &mut mn, &mut mx);
        y += 32;
    }
    let sy0 = ((mn.floor() as i32) - 8).max(0);
    let sy1 = ((mx.ceil() as i32) + 1 + 8).min(h);
    if sy1 <= sy0 {
        // 源带整体落在帧外 (大位移帧的边缘子带, 如无跟踪序列末帧
        // 纵向漂移数百 px): warp 对这些输出像素的 feather 权重恒为
        // 0, 读哪一行都不参与累加, 只需给一个帧内的非空范围。
        // 必须贴最近的帧边缘, 不能回退到输出带 ±8: pass A 先按
        // chunk 级 source_range 做 begin_band_frame 区域解码, 子带
        // read_band 必须落在该区域内; chunk 部分入帧时其区域贴着
        // 帧边缘 (sy1=h 或 sy0=0, 再 ±16 扩围), 贴边薄带恒被包含,
        // 而输出带位置的回退范围在大位移下远在区域之外, 区域版
        // 去马赛克按 (y-oy)*stride 索引即负数回绕 panic
        // (M31 30 张 CR2: 位移约 +647px, 子带 2944..3072 回退读
        // 2936..3080, 区域却只含 3182..3464)。
        if mx < 0.0 {
            return (0, 1.min(h));
        }
        return ((h - 1).max(0), h);
    }
    (sy0, sy1)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stage_sample(
    st_r: &mut [f32],
    st_g: &mut [f32],
    st_b: &mut [f32],
    st_w: &mut [f32],
    st_sq: Option<&mut [f32]>,
    j: usize,
    wgt: f32,
    r: f32,
    g: f32,
    b: f32,
) {
    // FITS BLANK/NaN and invalid samples produced by interpolation must never
    // enter the staging planes. This guard is intentionally shared by both
    // aligned and unaligned accumulation paths. A future explicit validity
    // mask can provide finer interpolation support; until then, reject the
    // entire RGB sample rather than allowing one NaN to poison the output.
    if !wgt.is_finite() || wgt <= 0.0
        || !r.is_finite() || !g.is_finite() || !b.is_finite()
    {
        return;
    }
    st_r[j] += wgt * r;
    st_g[j] += wgt * g;
    st_b[j] += wgt * b;
    st_w[j] += wgt;
    if let Some(sq) = st_sq {
        let l = 0.299 * r + 0.587 * g + 0.114 * b;
        sq[j] += wgt * l * l;
    }
}

pub(super) fn flush_one(st: &BandStore, plane: i32, w: i32, y0: i32, rows: i32, staging: &[f32]) -> LRes<()> {
    let mut band = vec![0f32; (rows * w) as usize];
    st.read_band_f(plane, y0, &mut band, rows)?;
    // v3.1.6 线四: 迭代器形式 (去下标边界检查, 利自动向量化);
    // 逐元素算术 (band += staging) 与下标形式逐字相同。
    for (b, s) in band.iter_mut().zip(staging.iter()) {
        *b += *s;
    }
    st.write_band_f(plane, y0, &band, rows)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
/// v3.1.4: 色度面平滑 — 3×3 中值 (去单格离群) + 高斯 σ3 格。
pub(super) fn smooth_chroma_grid(v: &[f32], gw: i32, gh: i32) -> Vec<f32> {
    let mut med = vec![0f32; v.len()];
    for y in 0..gh {
        for x in 0..gw {
            let mut t = [0f32; 9];
            let mut k = 0usize;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let xx = (x + dx).clamp(0, gw - 1);
                    let yy = (y + dy).clamp(0, gh - 1);
                    t[k] = v[(yy * gw + xx) as usize];
                    k += 1;
                }
            }
            t.sort_by(|a, b| a.total_cmp(b));
            med[(y * gw + x) as usize] = t[4];
        }
    }
    // σ6 格 (≈96px): 校正面必须比色斑关心的 4–32px 尺度平滑得多。
    // run314e 用 σ3 格时, 16px 格面双线性刻面把校正场自身的结构
    // 印进堆栈 (D1/D5 色斑多格上升, §25); σ6 后刻面尺度 ≥96px,
    // 落到 ≥32px 带外, 且帧间梯度本身是 ≥200px 尺度, 信号不丢。
    gauss_blur_sep(&med, gw, gh, 6.0)
}

/// v3.1.4: 色度格双线性采样 (格坐标, 边缘钳制)。
pub(super) fn sample_chroma_grid(v: &[f32], gw: i32, gh: i32, fx: f64, fy: f64) -> f32 {
    let fx = fx.clamp(0.0, (gw - 1) as f64);
    let fy = fy.clamp(0.0, (gh - 1) as f64);
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let x1 = (x0 + 1).min(gw - 1);
    let y1 = (y0 + 1).min(gh - 1);
    let xf = (fx - x0 as f64) as f32;
    let yf = (fy - y0 as f64) as f32;
    let top = v[(y0 * gw + x0) as usize] * (1.0 - xf) + v[(y0 * gw + x1) as usize] * xf;
    let bot = v[(y1 * gw + x0) as usize] * (1.0 - xf) + v[(y1 * gw + x1) as usize] * xf;
    top * (1.0 - yf) + bot * yf
}

/// v3.1.4: 校正格鲁棒钳制 — 中位 ± 6·(1.4826·MAD), 防个别格
/// (亮星云/地面灯污染的格) 把校正带偏。
pub(super) fn clamp_chroma_grid(v: &mut [f32]) {
    if v.is_empty() {
        return;
    }
    let mut s: Vec<f32> = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let med = s[s.len() / 2];
    let mut dev: Vec<f32> = v.iter().map(|x| (x - med).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    let sig = 1.4826 * dev[dev.len() / 2] as f64;
    if sig <= 0.0 {
        return;
    }
    let lo = (med as f64 - 6.0 * sig) as f32;
    let hi = (med as f64 + 6.0 * sig) as f32;
    for x in v.iter_mut() {
        *x = x.clamp(lo, hi);
    }
}

/// v3.1.4: 把校正格扣减到 warp 后的 R/B 带 (G 锚不动)。
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_chroma_corr(
    rp: &mut [f32],
    bp: &mut [f32],
    corr: &[Vec<f32>; 2],
    gw: i32,
    gh: i32,
    cell: f64,
    w: i32,
    y0: i32,
    rows: i32,
) {
    if gw <= 0 || gh <= 0 || cell <= 0.0 {
        return;
    }
    let wu = w as usize;
    let mut x0v = vec![0i32; wu];
    let mut xfv = vec![0f32; wu];
    for x in 0..wu {
        let fx = ((x as f64 + 0.5) / cell - 0.5).clamp(0.0, (gw - 1) as f64);
        let x0 = fx.floor() as i32;
        x0v[x] = x0;
        xfv[x] = (fx - x0 as f64) as f32;
    }
    for yy in 0..rows {
        let fy = (((y0 + yy) as f64 + 0.5) / cell - 0.5).clamp(0.0, (gh - 1) as f64);
        let y0i = fy.floor() as i32;
        let yf = (fy - y0i as f64) as f32;
        let y1i = (y0i + 1).min(gh - 1);
        let base = (yy * w) as usize;
        for x in 0..wu {
            let x0 = x0v[x];
            let xf = xfv[x];
            let x1 = (x0 + 1).min(gw - 1);
            let j = base + x;
            for plane in 0..2usize {
                let g = &corr[plane];
                let top = g[(y0i * gw + x0) as usize] * (1.0 - xf)
                    + g[(y0i * gw + x1) as usize] * xf;
                let bot = g[(y1i * gw + x0) as usize] * (1.0 - xf)
                    + g[(y1i * gw + x1) as usize] * xf;
                let v = top * (1.0 - yf) + bot * yf;
                if plane == 0 {
                    rp[j] -= v;
                } else {
                    bp[j] -= v;
                }
            }
        }
    }
}

pub(super) fn accumulate_pass_a(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    acc: &mut LAccum,
    opt: &LinOptions,
    w: i32,
    h: i32,
    checkpoint: Option<&CheckpointConfig>,
    journal: Option<&mut crate::linear_checkpoint::LinearJournal>,
) -> LRes<()> {
    // 流星融合的天空门需要逐像素 σ (由 sum_sq 得到): 关闭纯净处理时也必须累积,
    // 否则 noise_sig 退化为 0.7*背景亮度, 暗天空上的流星被整条拒绝。
    let purity = opt.purity || opt.meteor;
    let cubic = opt.interp_cubic;
    let meteor = acc.p_max_r >= 0;
    // v3.1.5 条带累积: 输出行按 CHUNK_A 分块, 每块由一个 worker
    // 按原帧序逐帧累加 — 块内每像素的帧序浮点加法顺序与
    // v3.1.4 帧-major 逐字一致 (等值性硬门的结构基础, 单
    // worker 时同一代码顺序执行)。帧解码改走区域解码 (与全帧
    // 解码逐值等价 — decodeq 工装在真实帧上实测, 仅末行单独
    // 成区的退化情形除外, 故过薄块并入前块、过薄源范围扩围;
    // pass B 自 v3.0 起即用区域解码)。
    // Use the exact same region geometry as the durable journal schema.
    // This prevents a future chunk-policy change from silently readdressing
    // checkpoint completion bits to different image rows.
    let chunks = crate::linear_checkpoint::pass_a_work_unit_ranges(h)?;
    let plans = std::mem::take(&mut acc.plans);
    // gate grid 预计算 (纯函数, 与串行懒缓存同值)
    let gate_grids: Vec<Option<skymask::GateGrid>> = plans
        .iter()
        .map(|p| {
            if acc.gated {
                Some(skymask::gate_grid_from_stars(&p.gate_stars, w, h))
            } else {
                None
            }
        })
        .collect();
    let (p_sum_r, p_sum_g, p_sum_b, p_sum_w, p_sum_sq) =
        (acc.p_sum_r, acc.p_sum_g, acc.p_sum_b, acc.p_sum_w, acc.p_sum_sq);
    let (p_max_r, p_max_g, p_max_b) = (acc.p_max_r, acc.p_max_g, acc.p_max_b);
    let p_silhouette = acc.p_silhouette;
    let p_partial = acc.p_partial;
    let partial_mode = opt.partial_mode;
    let hdr = opt.hdr_bracket;
    let (sat_lo, sat_hi, sat_floor, sat_fmode) = (hdr_sat_lo(), hdr_sat_hi(), hdr_sat_floor(), hdr_sat_floor_mode());
    let p_arg = acc.p_arg;
    let (cgw, cgh, ccell) = (acc.chroma_gw, acc.chroma_gh, acc.chroma_cell);
    let st_ref: &BandStore = store;
    let job = |ci: usize, s: &mut dyn LinearSource| -> LRes<f64> {
        let (cy0, cy1) = chunks[ci];
        let mut dec = 0.0f64;
        let bn_max = (BAND_A * w) as usize;
        let mut st_r = vec![0f32; bn_max];
        let mut st_g = vec![0f32; bn_max];
        let mut st_b = vec![0f32; bn_max];
        let mut st_w = vec![0f32; bn_max];
        let mut st_sq = if purity { vec![0f32; bn_max] } else { Vec::new() };
        for (pi, plan) in plans.iter().enumerate() {
            let gg = gate_grids[pi].as_ref();
            // 区域解码范围: 无变换帧 = 本块行; 有变换帧 = 本块源
            // 范围 ±16 行余量 (保证各子带的源范围被包含)。过薄
            // (<16 行) 时扩围, 读带仍取精确子范围。
            let (by0, by1) = if let Some(tf) = &plan.tf {
                let (sy0, sy1) = source_range(tf, w, h, cy0, cy1);
                expand_min_rows((sy0 - 16).max(0), (sy1 + 16).min(h), h)
            } else if cy1 - cy0 < 16 && cy0 > 0 {
                ((cy1 - 16).max(0), cy1)
            } else {
                (cy0, cy1)
            };
            let t_bf = std::time::Instant::now();
            s.begin_band_frame(plan.index, by0, by1)?;
            dec += t_bf.elapsed().as_secs_f64();
            let res = (|| -> LRes<()> {
                for y0 in (cy0..cy1).step_by(BAND_A as usize) {
                    crate::progress::check();
                    let y1 = (y0 + BAND_A).min(cy1);
                    let rows = y1 - y0;
                    let bn = (rows * w) as usize;
                    st_r[..bn].fill(0.0);
                    st_g[..bn].fill(0.0);
                    st_b[..bn].fill(0.0);
                    st_w[..bn].fill(0.0);
                    if purity {
                        st_sq[..bn].fill(0.0);
                    }
                    let (mut mx_r, mut mx_g, mut mx_b) = (Vec::new(), Vec::new(), Vec::new());
                    let mut arg_b: Vec<u16> = Vec::new();
                    let fidx = plan.index.clamp(0, 65535) as u16;
                    if meteor {
                        arg_b = posts::band_h(st_ref, p_arg, w, y0, rows)?;
                        mx_r = posts::band_f(st_ref, p_max_r, w, y0, rows)?;
                        mx_g = posts::band_f(st_ref, p_max_g, w, y0, rows)?;
                        mx_b = posts::band_f(st_ref, p_max_b, w, y0, rows)?;
                    }
                    // 对齐差的帧只进平均, 不进 max: 先留底, 本帧累加后还原
                    let mut max_keep = (meteor && opt.meteor_skip.contains(&plan.index))
                        .then(|| (mx_r.clone(), mx_g.clone(), mx_b.clone(), arg_b.clone()));
                    if plan.tf.is_none() {
                        let mut s_r = vec![0f32; bn];
                        let mut s_g = vec![0f32; bn];
                        let mut s_b = vec![0f32; bn];
                        let mut s_valid = vec![0u8; bn];
                        s.read_band_with_mask(y0, y1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                        let gate = gg.map(|g| {
                            let mut gv = vec![0f32; bn];
                            skymask::gate_band_from_grid(g, w, h, y0, y1, &mut gv);
                            gv
                        });
                        let sil = if plan.index != 0 && p_silhouette >= 0 {
                            Some(posts::band_f(st_ref, p_silhouette, w, y0, rows)?)
                        } else {
                            None
                        };
                        let part = if plan.index != 0 && p_partial >= 0 {
                            Some(posts::band_f(st_ref, p_partial, w, y0, rows)?)
                        } else {
                            None
                        };
                        for j in 0..bn {
                            if s_valid[j] == 0 { continue; }
                            let mut wgt = gate.as_ref().map_or(1.0, |g| g[j]) * plan.qw;
                            if let Some(sf) = &sil {
                                wgt *= 1.0 - sf[j];
                            }
                            if hdr {
                                wgt *= hdr_weight([s_r[j], s_g[j], s_b[j]], plan.gain, plan.off, sat_lo, sat_hi, sat_floor, sat_fmode);
                            }
                            if partial_mode == PARTIAL_FREEZE {
                                if let Some(sel) = &part {
                                    wgt *= 1.0 - sel[j];
                                }
                            }
                            if wgt <= 0.0 {
                                continue;
                            }
                            stage_sample(
                                &mut st_r,
                                &mut st_g,
                                &mut st_b,
                                &mut st_w,
                                if purity { Some(&mut st_sq) } else { None },
                                j,
                                wgt,
                                s_r[j],
                                s_g[j],
                                s_b[j],
                            );
                            if meteor
                                && part.as_ref().map_or(true, |sel| sel[j] <= 0.5)
                                && (!hdr || hdr_max_ok([s_r[j], s_g[j], s_b[j]], plan.gain, plan.off, sat_lo, sat_hi))
                            {
                                if s_r[j] > mx_r[j] {
                                    mx_r[j] = s_r[j];
                                }
                                if s_g[j] > mx_g[j] {
                                    mx_g[j] = s_g[j];
                                    arg_b[j] = fidx;
                                }
                                if s_b[j] > mx_b[j] {
                                    mx_b[j] = s_b[j];
                                }
                            }
                        }
                    } else {
                        let tf = plan.tf.as_ref().unwrap();
                        let (sy0, sy1) = source_range(tf, w, h, y0, y1);
                        let sn = ((sy1 - sy0) * w) as usize;
                        let mut s_r = vec![0f32; sn];
                        let mut s_g = vec![0f32; sn];
                        let mut s_b = vec![0f32; sn];
                        let mut s_valid = vec![0u8; sn];
                        s.read_band_with_mask(sy0, sy1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                        let mut wr = if cubic {
                            warp_band_sub_f_cubic(&s_r, Some(&s_g), Some(&s_b), sy0, w, h, tf, FEATHER_PX, y0, y1)
                        } else {
                            warp_band_sub_f(&s_r, Some(&s_g), Some(&s_b), sy0, w, h, tf, FEATHER_PX, y0, y1)
                        };
                        // Warp the validity plane with the same geometry. Requiring
                        // essentially full valid support is conservative and prevents
                        // interpolation across FITS BLANK / decoder-invalid holes.
                        let valid_f: Vec<f32> = s_valid.iter().map(|&v| if v != 0 { 1.0 } else { 0.0 }).collect();
                        let warped_valid = warp_band_sub_f(&valid_f, None, None, sy0, w, h, tf, FEATHER_PX, y0, y1);
                        // v3.1.4: 逐帧低频色度归一化 (warp 后、累加前扣减)
                        if let Some(corr) = &plan.chroma_corr {
                            if let Some(bp) = wr.b.as_mut() {
                                apply_chroma_corr(
                                    &mut wr.r,
                                    bp,
                                    corr,
                                    cgw,
                                    cgh,
                                    ccell,
                                    w,
                                    y0,
                                    y1 - y0,
                                );
                            }
                        }
                        // v38: 混合曝光匹配先做乘性线性归一化，再做加性背景偏移。
                        if plan.gain != 1.0 {
                            for v in wr.r.iter_mut() { *v *= plan.gain; }
                            if let Some(gp) = wr.g.as_mut() { for v in gp.iter_mut() { *v *= plan.gain; } }
                            if let Some(bp) = wr.b.as_mut() { for v in bp.iter_mut() { *v *= plan.gain; } }
                        }
                        // 帧质量: 逐帧天空背景归一化 (加性, 线性域; 参考帧偏移恒为 0)
                        if plan.off != [0.0f32; 3] {
                            for v in wr.r.iter_mut() {
                                *v += plan.off[0];
                            }
                            if let Some(gp) = wr.g.as_mut() {
                                for v in gp.iter_mut() {
                                    *v += plan.off[1];
                                }
                            }
                            if let Some(bp) = wr.b.as_mut() {
                                for v in bp.iter_mut() {
                                    *v += plan.off[2];
                                }
                            }
                        }
                        let gw = gg.map(|g| {
                            let mut gate = vec![0f32; sn];
                            skymask::gate_band_from_grid(g, w, h, sy0, sy1, &mut gate);
                            warp_band_sub_f(&gate, None, None, sy0, w, h, tf, FEATHER_PX, y0, y1)
                        });
                        let wr_g = wr.g.as_ref().unwrap();
                        let wr_b = wr.b.as_ref().unwrap();
                        let sil = if plan.index != 0 && p_silhouette >= 0 {
                            Some(posts::band_f(st_ref, p_silhouette, w, y0, rows)?)
                        } else {
                            None
                        };
                        let part = if plan.index != 0 && p_partial >= 0 {
                            Some(posts::band_f(st_ref, p_partial, w, y0, rows)?)
                        } else {
                            None
                        };
                        for j in 0..bn {
                            if warped_valid.r[j] < 0.999 { continue; }
                            let mut wgt = wr.weight[j] * plan.qw;
                            if let Some(sf) = &sil {
                                wgt *= 1.0 - sf[j];
                            }
                            if hdr {
                                wgt *= hdr_weight([wr.r[j], wr_g[j], wr_b[j]], plan.gain, plan.off, sat_lo, sat_hi, sat_floor, sat_fmode);
                            }
                            if partial_mode == PARTIAL_FREEZE {
                                if let Some(sel) = &part {
                                    wgt *= 1.0 - sel[j];
                                }
                            }
                            if wgt <= 0.0 {
                                continue;
                            }
                            if let Some(gwv) = &gw {
                                wgt *= gwv.r[j];
                                if wgt <= 0.004 {
                                    continue;
                                }
                            }
                            stage_sample(
                                &mut st_r,
                                &mut st_g,
                                &mut st_b,
                                &mut st_w,
                                if purity { Some(&mut st_sq) } else { None },
                                j,
                                wgt,
                                wr.r[j],
                                wr_g[j],
                                wr_b[j],
                            );
                            // v68.33: max 平面只收 feather 权重 >=0.5 的样本。
                            // 旧口径边缘低权重样本全值进 max, 源帧顶边
                            // (传感器边框/低覆盖) 伪影被流星融合整带注入
                            // (M45 顶边 25-44 行红橙带, 行中位 R145)。
                            // SF_METEOR_EDGE_PX=0 时回旧口径 (归因 A/B)。
                            if meteor
                                && (wr.weight[j] >= 0.5
                                    || std::env::var("SF_METEOR_EDGE_PX").map(|v| v == "0").unwrap_or(false))
                                && part.as_ref().map_or(true, |sel| sel[j] <= 0.5)
                                && (!hdr || hdr_max_ok([wr.r[j], wr_g[j], wr_b[j]], plan.gain, plan.off, sat_lo, sat_hi))
                            {
                                if wr.r[j] > mx_r[j] {
                                    mx_r[j] = wr.r[j];
                                }
                                if wr_g[j] > mx_g[j] {
                                    mx_g[j] = wr_g[j];
                                    arg_b[j] = fidx;
                                }
                                if wr_b[j] > mx_b[j] {
                                    mx_b[j] = wr_b[j];
                                }
                            }
                        }
                    }
                    if let Some((kr, kg, kb, ka)) = max_keep.take() {
                        (mx_r, mx_g, mx_b, arg_b) = (kr, kg, kb, ka);
                    }
                    if meteor {
                        st_ref.write_band_f(p_max_r, y0, &mx_r, rows)?;
                        st_ref.write_band_f(p_max_g, y0, &mx_g, rows)?;
                        st_ref.write_band_f(p_max_b, y0, &mx_b, rows)?;
                        st_ref.write_band_h(p_arg, y0, &arg_b, rows)?;
                    }
                    flush_one(st_ref, p_sum_r, w, y0, rows, &st_r[..bn])?;
                    flush_one(st_ref, p_sum_g, w, y0, rows, &st_g[..bn])?;
                    flush_one(st_ref, p_sum_b, w, y0, rows, &st_b[..bn])?;
                    flush_one(st_ref, p_sum_w, w, y0, rows, &st_w[..bn])?;
                    if purity {
                        flush_one(st_ref, p_sum_sq, w, y0, rows, &st_sq[..bn])?;
                    }
                }
                Ok(())
            })();
            s.end_frame();
            res?;
            crate::progress::tick();
        }
        Ok(dec)
    };
    let done_a = |ci: usize| {
        journal.as_ref().and_then(|j| j.pass_a_done.get(ci).copied()).unwrap_or(false)
    };
    let pending: Vec<usize> = (0..chunks.len()).filter(|&ci| !done_a(ci)).collect();
    crate::progress::begin(pending.len() * plans.len());
    let threads = par_threads_accum(opt, w);
    let sums = if let (Some(cfg), Some(journal)) = (checkpoint, journal) {
        run_checkpointed(&pending, threads, src, &job, opt.checkpoint_interval_secs, |units| {
            let generation = crate::linear_checkpoint_bundle::next_generation_id();
            crate::linear_checkpoint_bundle::commit_units(
                &cfg.dir, &cfg.journal_path(), store, journal, &plans, true, units, &generation,
            )
        })?
    } else {
        par_for_each_src(chunks.len(), threads, &*src, &job)?
    };
    // 计时归因: 单 worker 时为串行累计值 (旧口径); 并行时取最大 worker 累计。
    acc.decode_secs += sums.iter().cloned().fold(0.0f64, f64::max);
    acc.plans = plans;
    Ok(())
}

/// 区域解码范围过薄时向两侧扩到至少 16 行 (钳制在 [0,h])。
pub(super) fn expand_min_rows(sy0: i32, sy1: i32, h: i32) -> (i32, i32) {
    let (mut lo, mut hi) = (sy0, sy1);
    while hi - lo < 16 && (lo > 0 || hi < h) {
        if lo > 0 {
            lo -= 1;
        }
        if hi - lo < 16 && hi < h {
            hi += 1;
        }
    }
    (lo, hi)
}
pub(super) fn finalize_pass_a(store: &mut BandStore, acc: &mut LAccum, w: i32, h: i32) -> LRes<()> {
    let total = (w * h) as i64;
    acc.p_mean_r = store.alloc(F32)?;
    acc.p_mean_g = store.alloc(F32)?;
    acc.p_mean_b = store.alloc(F32)?;
    acc.p_cov = store.alloc(U8)?;
    let purity = acc.p_sum_sq >= 0;
    if purity {
        acc.p_sig = store.alloc(F32)?;
    }
    const BAND: i32 = 256;
    let mut lum_samp = vec![0f32; ((total / 89) as usize).max(1)];
    let mut si = 0usize;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let bn = (rows * w) as usize;
        let sum_w = posts::band_f(store, acc.p_sum_w, w, y0, rows)?;
        let s_r = posts::band_f(store, acc.p_sum_r, w, y0, rows)?;
        let s_g = posts::band_f(store, acc.p_sum_g, w, y0, rows)?;
        let s_b = posts::band_f(store, acc.p_sum_b, w, y0, rows)?;
        let mut m_r = vec![0f32; bn];
        let mut m_g = vec![0f32; bn];
        let mut m_b = vec![0f32; bn];
        let mut cov = vec![0u8; bn];
        for j in 0..bn {
            let sw = sum_w[j];
            cov[j] = (255.0 * (sw / acc.valid as f32).clamp(0.0, 1.0)).round() as u8;
            let (mut vr, mut vg, mut vb) = (s_r[j], s_g[j], s_b[j]);
            if sw > 0.0 {
                let iw = 1.0 / sw;
                vr *= iw;
                vg *= iw;
                vb *= iw;
            }
            m_r[j] = vr;
            m_g[j] = vg;
            m_b[j] = vb;
            let gj = y0 * w + j as i32;
            if gj % 89 == 0 && si < lum_samp.len() {
                lum_samp[si] = 0.299 * vr + 0.587 * vg + 0.114 * vb;
                si += 1;
            }
        }
        store.write_band_f(acc.p_mean_r, y0, &m_r, rows)?;
        store.write_band_f(acc.p_mean_g, y0, &m_g, rows)?;
        store.write_band_f(acc.p_mean_b, y0, &m_b, rows)?;
        store.write_band_b(acc.p_cov, y0, &cov, rows)?;
    }
    store.free_plane(acc.p_sum_r);
    store.free_plane(acc.p_sum_g);
    store.free_plane(acc.p_sum_b);
    // These planes are no longer part of the live accumulator after the
    // mean image has been materialized. Clear their handles immediately so a
    // Pass B checkpoint cannot serialize stale, already-freed BandStore IDs.
    acc.p_sum_r = -1;
    acc.p_sum_g = -1;
    acc.p_sum_b = -1;
    let mut ls = lum_samp[..si].to_vec();
    ls.sort_by(|a, b| a.total_cmp(b));
    let mut bg_lum = if si > 0 { ls[si / 2] } else { 0.015 };
    if bg_lum <= 1e-6 {
        bg_lum = 0.015;
    }
    if purity {
        let sig_floor = (CLIP_FLOOR_FRAC * bg_lum as f64) as f32;
        let mut sig_samp = vec![0f32; ((total / 89) as usize).max(1)];
        let mut qi = 0usize;
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let bn = (rows * w) as usize;
            let sum_w = posts::band_f(store, acc.p_sum_w, w, y0, rows)?;
            let sum_sq = posts::band_f(store, acc.p_sum_sq, w, y0, rows)?;
            let m_r = posts::band_f(store, acc.p_mean_r, w, y0, rows)?;
            let m_g = posts::band_f(store, acc.p_mean_g, w, y0, rows)?;
            let m_b = posts::band_f(store, acc.p_mean_b, w, y0, rows)?;
            let cov = posts::band_b(store, acc.p_cov, w, y0, rows)?;
            let mut sig = vec![0f32; bn];
            for j in 0..bn {
                let sw = sum_w[j];
                if sw <= 0.0 {
                    sig[j] = sig_floor;
                } else {
                    let iw = 1.0 / sw;
                    let mean_l = 0.299 * m_r[j] + 0.587 * m_g[j] + 0.114 * m_b[j];
                    let var_l = (sum_sq[j] * iw) as f64 - (mean_l as f64) * (mean_l as f64);
                    sig[j] = var_l.max(0.0).sqrt() as f32 + sig_floor;
                }
                let gj = y0 * w + j as i32;
                if gj % 89 == 0 && qi < sig_samp.len() && cov[j] != 0 {
                    sig_samp[qi] = sig[j];
                    qi += 1;
                }
            }
            store.write_band_f(acc.p_sig, y0, &sig, rows)?;
        }
        if qi > 0 {
            let mut ss = sig_samp[..qi].to_vec();
            ss.sort_by(|a, b| a.total_cmp(b));
            acc.noise_sig = ss[qi / 2];
        } else {
            acc.noise_sig = 0.7 * bg_lum;
        }
    } else {
        acc.noise_sig = 0.7 * bg_lum;
    }
    store.free_plane(acc.p_sum_w);
    acc.p_sum_w = -1;
    if acc.p_sum_sq >= 0 {
        store.free_plane(acc.p_sum_sq);
        acc.p_sum_sq = -1;
    }
    Ok(())
}

pub(super) fn apply_sigma_clip_pass_b(
    src: &mut dyn LinearSource,
    store: &mut BandStore,
    acc: &mut LAccum,
    opt: &LinOptions,
    w: i32,
    h: i32,
    checkpoint: Option<&CheckpointConfig>,
    journal: Option<&mut crate::linear_checkpoint::LinearJournal>,
) -> LRes<()> {
    // v3.1.5: 带间并行 — 每带独立 (读 pass A 均值/σ 平面与各帧
    // 本带源数据, 只写本带均值行), worker 各持 fork 帧源; 带内
    // 逐帧 clip_sample 的累加顺序与串行逐字一致。单 worker 时
    // 同一代码顺序执行。
    let plans = std::mem::take(&mut acc.plans);
    let gate_grids: Vec<Option<skymask::GateGrid>> = plans
        .iter()
        .map(|p| {
            if acc.gated {
                Some(skymask::gate_grid_from_stars(&p.gate_stars, w, h))
            } else {
                None
            }
        })
        .collect();
    let (p_mean_r, p_mean_g, p_mean_b, p_sig) =
        (acc.p_mean_r, acc.p_mean_g, acc.p_mean_b, acc.p_sig);
    // v68.36 PSF 豁免 sigma 截断 (换判据): 消融分离坐实 purity 两机制中
    // sigma 截断第二遍是弱峰主衰减者 (M45 前 8 帧固定阈 5σ: base
    // nebula/field 203/280, 只关平滑 278/394, 只关截断 637/819,
    // 全关 766/993; 且截断使 hp_mad 升高 8.28->9.52)。截断对噪声峰
    // 的收缩本是其职责, 但 PSF 形真弱星 (邻比 ~0.6, mf>=3) 同样被
    // 收缩 (28 帧 5-6σ PSF 形星衰减至 0.72)。新判据: pass A 均值图
    // 上算 mf 保护门 (posts::purity_mf_gate, ROC 见 posts 注释),
    // 门内像素截断倍数由 2.5 放宽至 SF_CLIP_PSF_SIGMA (默认 5.0),
    // 门外保持 2.5 瞬变拒绝不变。SF_CLIP_PSF=0 精确回 v68.32。
    let psf_on = std::env::var("SF_CLIP_PSF").map(|v| v != "0").unwrap_or(true);
    let k_psf = std::env::var("SF_CLIP_PSF_SIGMA")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| *v > 0.0)
        .unwrap_or(5.0);
    let mut p_gate = -1i32;
    if psf_on {
        let t0 = std::env::var("SF_CLIP_PSF_T0")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.8)
            .max(0.0);
        let t1 = std::env::var("SF_CLIP_PSF_T1")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(3.2)
            .max(t0 + 0.01);
        p_gate = store.alloc(F32)?;
        const STRIP: i32 = 256;
        const M: i32 = 12;
        for y0 in (0..h).step_by(STRIP as usize) {
            let y1 = (y0 + STRIP).min(h);
            let sy0 = (y0 - M).max(0);
            let sy1 = (y1 + M).min(h);
            let sh = sy1 - sy0;
            let mr = posts::band_f(store, p_mean_r, w, sy0, sh)?;
            let mg = posts::band_f(store, p_mean_g, w, sy0, sh)?;
            let mb = posts::band_f(store, p_mean_b, w, sy0, sh)?;
            let lum: Vec<f32> = (0..mr.len())
                .map(|j| 0.299 * mr[j] + 0.587 * mg[j] + 0.114 * mb[j])
                .collect();
            let gate = posts::purity_mf_gate(&lum, w, sh, t0, t1);
            let from = ((y0 - sy0) * w) as usize;
            let to = ((y1 - sy0) * w) as usize;
            store.write_band_f(p_gate, y0, &gate[from..to], y1 - y0)?;
        }
    }
    let (cgw, cgh, ccell) = (acc.chroma_gw, acc.chroma_gh, acc.chroma_cell);
    let p_silhouette = acc.p_silhouette;
    let p_partial = acc.p_partial;
    let partial_mode = opt.partial_mode;
    let hdr = opt.hdr_bracket;
    let (sat_lo, sat_hi, sat_floor, sat_fmode) = (hdr_sat_lo(), hdr_sat_hi(), hdr_sat_floor(), hdr_sat_floor_mode());
    let cubic = opt.interp_cubic;
    let st_ref: &BandStore = store;
    let n_bands = crate::linear_checkpoint::pass_b_work_unit_count(h as u32);
    let job = |bi: usize, s: &mut dyn LinearSource| -> LRes<f64> {
        let (y0, y1) = crate::linear_checkpoint::pass_b_work_unit_range(bi, h)
            .ok_or_else(|| "Pass B 工作条带索引超出图像范围".to_string())?;
        let rows = y1 - y0;
        let bn = (rows * w) as usize;
        let mut dec = 0.0f64;
        let mut st_r = vec![0f32; bn];
        let mut st_g = vec![0f32; bn];
        let mut st_b = vec![0f32; bn];
        let mut st_w = vec![0f32; bn];
        let mut st_cnt = vec![0u16; bn];
        let mut m_r = posts::band_f(st_ref, p_mean_r, w, y0, rows)?;
        let mut m_g = posts::band_f(st_ref, p_mean_g, w, y0, rows)?;
        let mut m_b = posts::band_f(st_ref, p_mean_b, w, y0, rows)?;
        let sig_b = posts::band_f(st_ref, p_sig, w, y0, rows)?;
        // v68.36: PSF 门带 (无门时空, clip_k 恒 clip_sigma())。
        let gate_b: Vec<f32> = if p_gate >= 0 {
            posts::band_f(st_ref, p_gate, w, y0, rows)?
        } else {
            Vec::new()
        };
        let k_base = clip_sigma();
        for (pi, plan) in plans.iter().enumerate() {
            let gg = gate_grids[pi].as_ref();
            if plan.tf.is_none() {
                let t_bf = std::time::Instant::now();
                s.begin_band_frame(plan.index, y0, y1)?;
                dec += t_bf.elapsed().as_secs_f64();
                let r = (|| -> LRes<()> {
                    let mut s_r = vec![0f32; bn];
                    let mut s_g = vec![0f32; bn];
                    let mut s_b = vec![0f32; bn];
                    let mut s_valid = vec![0u8; bn];
                    s.read_band_with_mask(y0, y1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                    let gate = gg.map(|g| {
                        let mut gv = vec![0f32; bn];
                        skymask::gate_band_from_grid(g, w, h, y0, y1, &mut gv);
                        gv
                    });
                    let sil = if plan.index != 0 && p_silhouette >= 0 {
                        Some(posts::band_f(st_ref, p_silhouette, w, y0, rows)?)
                    } else {
                        None
                    };
                    let part = if plan.index != 0 && p_partial >= 0 && partial_mode == PARTIAL_FREEZE {
                        Some(posts::band_f(st_ref, p_partial, w, y0, rows)?)
                    } else {
                        None
                    };
                    for j in 0..bn {
                        if s_valid[j] == 0 { continue; }
                        let mut wgt = gate.as_ref().map_or(1.0, |g| g[j]) * plan.qw;
                        if let Some(sf) = &sil {
                            wgt *= 1.0 - sf[j];
                        }
                        if hdr {
                            wgt *= hdr_weight([s_r[j], s_g[j], s_b[j]], plan.gain, plan.off, sat_lo, sat_hi, sat_floor, sat_fmode);
                        }
                        if let Some(sel) = &part {
                            wgt *= 1.0 - sel[j];
                        }
                        if wgt <= 0.0 {
                            continue;
                        }
                        clip_sample(
                            &m_r, &m_g, &m_b, &sig_b,
                            &mut st_r, &mut st_g, &mut st_b, &mut st_w, &mut st_cnt,
                            j, wgt, s_r[j], s_g[j], s_b[j],
                            if gate_b.is_empty() { k_base } else { k_base + gate_b[j].clamp(0.0, 1.0) * (k_psf - k_base) },
                        );
                    }
                    Ok(())
                })();
                s.end_frame();
                r?;
            } else {
                let tf = plan.tf.as_ref().unwrap();
                let (sy0, sy1) = source_range(tf, w, h, y0, y1);
                let t_bf = std::time::Instant::now();
                s.begin_band_frame(plan.index, sy0, sy1)?;
                dec += t_bf.elapsed().as_secs_f64();
                let r = (|| -> LRes<()> {
                    let sn = ((sy1 - sy0) * w) as usize;
                    let mut s_r = vec![0f32; sn];
                    let mut s_g = vec![0f32; sn];
                    let mut s_b = vec![0f32; sn];
                    let mut s_valid = vec![0u8; sn];
                    s.read_band_with_mask(sy0, sy1, &mut s_r, &mut s_g, &mut s_b, &mut s_valid)?;
                    let mut wr = if cubic {
                        warp_band_sub_f_cubic(&s_r, Some(&s_g), Some(&s_b), sy0, w, h, tf, FEATHER_PX, y0, y1)
                    } else {
                        warp_band_sub_f(&s_r, Some(&s_g), Some(&s_b), sy0, w, h, tf, FEATHER_PX, y0, y1)
                    };
                    let valid_f: Vec<f32> = s_valid.iter().map(|&v| if v != 0 { 1.0 } else { 0.0 }).collect();
                    let warped_valid = warp_band_sub_f(&valid_f, None, None, sy0, w, h, tf, FEATHER_PX, y0, y1);
                    // v3.1.4: 与 pass A 相同的逐帧色度归一化
                    if let Some(corr) = &plan.chroma_corr {
                        if let Some(bp) = wr.b.as_mut() {
                            apply_chroma_corr(
                                &mut wr.r,
                                bp,
                                corr,
                                cgw,
                                cgh,
                                ccell,
                                w,
                                y0,
                                y1 - y0,
                            );
                        }
                    }
                    // v38: 混合曝光匹配先做乘性线性归一化，再做加性背景偏移。
                    if plan.gain != 1.0 {
                        for v in wr.r.iter_mut() { *v *= plan.gain; }
                        if let Some(gp) = wr.g.as_mut() { for v in gp.iter_mut() { *v *= plan.gain; } }
                        if let Some(bp) = wr.b.as_mut() { for v in bp.iter_mut() { *v *= plan.gain; } }
                    }
                    // 帧质量: 逐帧天空背景归一化 (加性, 线性域; 参考帧偏移恒为 0)
                    if plan.off != [0.0f32; 3] {
                        for v in wr.r.iter_mut() {
                            *v += plan.off[0];
                        }
                        if let Some(gp) = wr.g.as_mut() {
                            for v in gp.iter_mut() {
                                *v += plan.off[1];
                            }
                        }
                        if let Some(bp) = wr.b.as_mut() {
                            for v in bp.iter_mut() {
                                *v += plan.off[2];
                            }
                        }
                    }
                    let gw = gg.map(|g| {
                        let mut gate = vec![0f32; sn];
                        skymask::gate_band_from_grid(g, w, h, sy0, sy1, &mut gate);
                        warp_band_sub_f(&gate, None, None, sy0, w, h, tf, FEATHER_PX, y0, y1)
                    });
                    let wr_g = wr.g.as_ref().unwrap();
                    let wr_b = wr.b.as_ref().unwrap();
                    let sil = if plan.index != 0 && p_silhouette >= 0 {
                        Some(posts::band_f(st_ref, p_silhouette, w, y0, rows)?)
                    } else {
                        None
                    };
                    let part = if plan.index != 0 && p_partial >= 0 && partial_mode == PARTIAL_FREEZE {
                        Some(posts::band_f(st_ref, p_partial, w, y0, rows)?)
                    } else {
                        None
                    };
                    for j in 0..bn {
                        if warped_valid.r[j] < 0.999 { continue; }
                        let mut wgt = wr.weight[j] * plan.qw;
                        if let Some(sf) = &sil {
                            wgt *= 1.0 - sf[j];
                        }
                        if hdr {
                            wgt *= hdr_weight([wr.r[j], wr_g[j], wr_b[j]], plan.gain, plan.off, sat_lo, sat_hi, sat_floor, sat_fmode);
                        }
                        if let Some(sel) = &part {
                            wgt *= 1.0 - sel[j];
                        }
                        if wgt <= 0.0 {
                            continue;
                        }
                        if let Some(gwv) = &gw {
                            wgt *= gwv.r[j];
                            if wgt <= 0.004 {
                                continue;
                            }
                        }
                        clip_sample(
                            &m_r, &m_g, &m_b, &sig_b,
                            &mut st_r, &mut st_g, &mut st_b, &mut st_w, &mut st_cnt,
                            j, wgt, wr.r[j], wr_g[j], wr_b[j],
                            if gate_b.is_empty() { k_base } else { k_base + gate_b[j].clamp(0.0, 1.0) * (k_psf - k_base) },
                        );
                    }
                    Ok(())
                })();
                s.end_frame();
                r?;
            }
            crate::progress::tick();
        }
        for j in 0..bn {
            if st_cnt[j] as i32 >= CLIP_MIN_KEPT && st_w[j] > 0.0 {
                let iw = 1.0 / st_w[j];
                m_r[j] = st_r[j] * iw;
                m_g[j] = st_g[j] * iw;
                m_b[j] = st_b[j] * iw;
            }
        }
        st_ref.write_band_f(p_mean_r, y0, &m_r, rows)?;
        st_ref.write_band_f(p_mean_g, y0, &m_g, rows)?;
        st_ref.write_band_f(p_mean_b, y0, &m_b, rows)?;
        Ok(dec)
    };
    let pending: Vec<usize> = (0..n_bands)
        .filter(|&bi| {
            !journal.as_ref().and_then(|j| j.pass_b_done.get(bi).copied()).unwrap_or(false)
        })
        .collect();
    crate::progress::begin(pending.len() * plans.len());
    let threads = par_threads_sigma(opt, w);
    let sums = if let (Some(cfg), Some(journal)) = (checkpoint, journal) {
        run_checkpointed(&pending, threads, src, &job, opt.checkpoint_interval_secs, |units| {
            let generation = crate::linear_checkpoint_bundle::next_generation_id();
            crate::linear_checkpoint_bundle::commit_units(
                &cfg.dir, &cfg.journal_path(), store, journal, &plans, false, units, &generation,
            )
        })
    } else {
        par_for_each_src(n_bands, threads, &*src, &job)
    };
    acc.plans = plans;
    if p_gate >= 0 {
        store.free_plane(p_gate);
    }
    let sums = sums?;
    acc.decode_secs += sums.iter().cloned().fold(0.0f64, f64::max);
    acc.clip_applied = true;
    Ok(())
}

pub(super) fn clip_sample(
    m_r: &[f32],
    m_g: &[f32],
    m_b: &[f32],
    sig_b: &[f32],
    st_r: &mut [f32],
    st_g: &mut [f32],
    st_b: &mut [f32],
    st_w: &mut [f32],
    st_cnt: &mut [u16],
    j: usize,
    wgt: f32,
    r: f32,
    g: f32,
    b: f32,
    clip_k: f32,
) {
    // 非有限值不能进入累加器：NaN 与阈值比较会返回 false，旧逻辑会把
    // NaN 直接写进 st_*，污染整像素最终均值。权重/基准/样本任一异常均跳过。
    if !wgt.is_finite() || wgt <= 0.0
        || !m_r[j].is_finite() || !m_g[j].is_finite() || !m_b[j].is_finite()
        || !sig_b[j].is_finite() || sig_b[j] < 0.0
        || !r.is_finite() || !g.is_finite() || !b.is_finite() {
        return;
    }
    let mean_l = 0.299 * m_r[j] + 0.587 * m_g[j] + 0.114 * m_b[j];
    let sample_l = 0.299 * r + 0.587 * g + 0.114 * b;
    let sig = sig_b[j];
    if !mean_l.is_finite() || !sample_l.is_finite()
        || (sample_l - mean_l).abs() > clip_k * sig {
        return;
    }
    // R34 色度/单通道离群保护: 防止纯色热噪点或彩色飞机频闪灯绕过亮度级 σ 裁剪。
    // 使用较宽的 1.35 * CLIP_SIGMA 单通道阈值，避免误伤正常彩色星点边缘。
    let ch_limit = (clip_k * 1.35) * sig;
    if (r - m_r[j]).abs() > ch_limit
        || (g - m_g[j]).abs() > ch_limit
        || (b - m_b[j]).abs() > ch_limit {
        return;
    }
    st_r[j] += wgt * r;
    st_g[j] += wgt * g;
    st_b[j] += wgt * b;
    st_w[j] += wgt;
    // u16 + saturating: >=256 帧不再回绕 (旧 u8 回绕使整像素回退未裁剪均值)。
    st_cnt[j] = st_cnt[j].saturating_add(1);
}

/// R34 迭代 Winsorized Sigma Clipping 单通道参考核 (对齐 PixInsight / Siril 标准)。
/// 通过迭代将极值钳制到 median ± winsor_k * σ 来抑制卫星/流星/宇宙线引起的
/// 方差掩蔽效应 (masking effect)，再使用非对称 [kappa_low, kappa_high] 进行最终剔除。
#[allow(dead_code)]
pub(super) fn winsorized_clip_pixel(
    samples: &[f32],
    kappa_low: f32,
    kappa_high: f32,
    winsor_k: f32,
    max_iters: usize,
    min_kept: usize,
) -> Option<f32> {
    let mut vals: Vec<f32> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if vals.is_empty() {
        return None;
    }
    if vals.len() < 3 {
        let sum: f64 = vals.iter().map(|&v| v as f64).sum();
        return Some((sum / vals.len() as f64) as f32);
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut med = vals[vals.len() / 2];
    let mut devs: Vec<f32> = vals.iter().map(|&v| (v - med).abs()).collect();
    devs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut sig = (1.4826 * devs[devs.len() / 2]).max(1e-6);

    let mut work = vals.clone();
    for _ in 0..max_iters {
        let lo = med - winsor_k * sig;
        let hi = med + winsor_k * sig;
        for (dst, &src) in work.iter_mut().zip(vals.iter()) {
            *dst = src.clamp(lo, hi);
        }
        let mut sorted = work.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let new_med = sorted[sorted.len() / 2];
        let mean: f64 = work.iter().map(|&v| v as f64).sum::<f64>() / work.len() as f64;
        let var: f64 = work
            .iter()
            .map(|&v| {
                let d = v as f64 - mean;
                d * d
            })
            .sum::<f64>()
            / (work.len() as f64 - 1.0).max(1.0);
        let new_sig = ((var.sqrt() as f32) * 1.134).max(1e-6);
        let rel_delta = (new_sig - sig).abs() / sig.max(1e-6);
        med = new_med;
        sig = new_sig;
        if rel_delta < 0.005 {
            break;
        }
    }

    let lo_cut = med - kappa_low * sig;
    let hi_cut = med + kappa_high * sig;
    let mut sum = 0.0f64;
    let mut cnt = 0usize;
    for &v in &vals {
        if v >= lo_cut && v <= hi_cut {
            sum += v as f64;
            cnt += 1;
        }
    }
    if cnt >= min_kept.max(1) {
        Some((sum / cnt as f64) as f32)
    } else {
        Some(med)
    }
}
