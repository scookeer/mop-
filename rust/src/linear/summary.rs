//! 摘要文本与进度汇报辅助。

use super::*;

// ================= 摘要文本 =================

pub(super) fn fallback_note(src: &dyn LinearSource) -> String {
    let (mut raw, mut fb, mut fits) = (0i32, 0i32, 0i32);
    for i in 0..src.count() {
        if src.is_raw(i) {
            raw += 1;
        } else if src.is_linear_data(i) {
            fits += 1;
        } else {
            fb += 1;
        }
    }
    if fits > 0 && raw == 0 && fb == 0 {
        format!("数据源: 线性数据 (FITS/TIFF) ({} 张, 走调性通路)\n", fits)
    } else if fb == 0 && fits == 0 {
        format!("数据源: 全部 RAW 解码 ({} 张)\n", raw)
    } else if raw == 0 && fits == 0 {
        "数据源: JPG/PNG 等普通图片 (按原图观感输出, 不再自动曝光, “后期调性”不适用)\n".to_string()
    } else {
        format!("数据源: RAW 解码 {} 张, 预览回退 {} 张\n", raw, fb)
    }
}

pub(super) fn frame_name(index: i32, opt: &LinOptions) -> String {
    if (index as usize) < opt.display_names.len() && !opt.display_names[index as usize].is_empty() {
        opt.display_names[index as usize].clone()
    } else {
        format!("第 {} 张", index + 1)
    }
}

pub(super) fn skip_notice(failed_indices: &[i32], opt: &LinOptions) -> Option<String> {
    if failed_indices.is_empty() {
        return None;
    }
    let mut sb = String::new();
    sb.push_str(&format!("\n有 {} 张未能对齐, 已跳过: ", failed_indices.len()));
    for (i, idx) in failed_indices.iter().enumerate() {
        if i > 0 {
            sb.push('、');
        }
        sb.push_str(&frame_name(*idx, opt));
    }
    sb.push_str("。成图只用了其余照片; 若这几张里有流星等重要画面, 可尝试减少一次选入的张数后重试。");
    Some(sb)
}

/// 星点否决圆盘: 半径随亮度分级 (亮星的弥散翼更宽), 全分辨率 px。
pub(super) fn star_veto_discs(stars: &[Star]) -> Vec<(f32, f32, f32)> {
    let mut order: Vec<usize> = (0..stars.len()).collect();
    order.sort_by(|&a, &b| stars[b].value.total_cmp(&stars[a].value));
    let n = order.len();
    let mut out = Vec::with_capacity(n);
    for (rank, &i) in order.iter().enumerate() {
        let r = if rank * 100 < n { 12.0 } else if rank * 10 < n { 8.0 } else { 5.0 };
        out.push((stars[i].x, stars[i].y, r));
    }
    out
}

/// v36.18: 多帧并集星点否决。各帧的星点经逆映射回参考系后按 6px 格聚合,
/// 至少 3 帧在同一处出现才算恒星 (流星头每帧位置不同, 不会成立)。
/// 这样对齐有残差的区域 (画面底部) 其他帧的星点位置也受保护, 不会被 max 平面注入成虚线。
pub(super) fn union_star_veto(
    plans: &[LPlan],
    all_stars: &[Vec<Star>],
    base: &[(f32, f32, f32)],
) -> Vec<(f32, f32, f32)> {
    use std::collections::HashMap;
    let mut cells: HashMap<(i32, i32), (f64, f64, u32, u32)> = HashMap::new();
    for plan in plans {
        let tf = match &plan.tf {
            Some(t) => t,
            None => continue,
        };
        let st = match all_stars.get(plan.index as usize) {
            Some(v) => v,
            None => continue,
        };
        let mut seen: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        for s in st {
            let (tx, ty) = (s.x as f64, s.y as f64);
            let (mut x, mut y) = (tx, ty);
            for _ in 0..3 {
                let (mx, my) = tf.map(x, y);
                x -= mx - tx;
                y -= my - ty;
            }
            if !x.is_finite() || !y.is_finite() || (x - tx).abs() > 30.0 || (y - ty).abs() > 30.0 {
                continue;
            }
            let key = ((x / 6.0).floor() as i32, (y / 6.0).floor() as i32);
            if !seen.insert(key) {
                continue;
            }
            let e = cells.entry(key).or_insert((0.0, 0.0, 0, 0));
            e.0 += x;
            e.1 += y;
            e.2 += 1;
        }
    }
    let mut out: Vec<(f32, f32, f32)> = base.to_vec();
    // 基础圆盘按 6px 格建索引, 避免重复加盘
    let mut have: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
    for &(x, y, _) in base {
        have.insert(((x / 3.0).floor() as i32, (y / 3.0).floor() as i32));
    }
    for (_, (sx, sy, c, _)) in cells.iter() {
        if *c < 3 {
            continue;
        }
        let x = (*sx / *c as f64) as f32;
        let y = (*sy / *c as f64) as f32;
        if have.contains(&((x / 3.0).floor() as i32, (y / 3.0).floor() as i32)) {
            continue;
        }
        out.push((x, y, 6.0));
    }
    out
}

pub(super) fn meteor_summary(changed: &[i32; 5]) -> String {
    let mut sb = String::new();
    sb.push_str(&format!("流星融合 (线性): 主档注入 {} px", changed[0]));
    if changed[0] > 0 {
        use std::sync::atomic::Ordering::Relaxed;
        let c: Vec<i64> = posts::METEOR_CELL.iter().map(|a| a.load(Relaxed)).collect();
        let l: Vec<i64> = posts::METEOR_LVL.iter().map(|a| a.load(Relaxed)).collect();
        sb.push_str(&format!(
            " (分区 3×3: {} {} {} / {} {} {} / {} {} {}; 融合前均值/背景 <1.3: {} · 1.3–3: {} · 3–10: {} · ≥10: {})",
            c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], l[0], l[1], l[2], l[3]
        ));
        let sky_sigma = f32::from_bits(posts::METEOR_NOISE_SIG_BITS.load(Relaxed));
        sb.push_str(&format!(
            "\n  纯天空加严: 挡掉 {} 个通道像素 (阈值 {}σ, 单帧噪声σ={:.5}); 另按\"超出量/自身帧间σ<{}\"挡掉 {} 个",
            posts::METEOR_SKY_REJ.load(Relaxed),
            posts::METEOR_SKY_NSIG,
            sky_sigma,
            posts::METEOR_SKY_RATIO,
            posts::METEOR_SKY_RATIO_REJ.load(Relaxed)
        ));
        // 按取得最大值的帧序号分桶 (0–9,10–19,…,60+): 全图 / 下 1/3
        let mut ball = [0i64; 7];
        let mut bbot = [0i64; 7];
        for i in 0..256usize {
            let b = (i / 10).min(6);
            ball[b] += posts::METEOR_FRM_ALL[i].load(Relaxed);
            bbot[b] += posts::METEOR_FRM_BOT[i].load(Relaxed);
        }
        sb.push_str(&format!(
            "\n  注入像素的最大值来自 (帧序 0–9 / 10–19 / 20–29 / 30–39 / 40–49 / 50–59 / 60+): 全图 {:?}; 下 1/3 {:?}",
            ball, bbot
        ));
        {
            let last = (0..256usize).rev().find(|&i| posts::METEOR_FRM_ALL[i].load(Relaxed) > 0 || posts::METEOR_SKY_FRM[i].load(Relaxed) > 0).unwrap_or(0);
            let all: Vec<i64> = (0..=last).map(|i| posts::METEOR_FRM_ALL[i].load(Relaxed)).collect();
            let sky: Vec<i64> = (0..=last).map(|i| posts::METEOR_SKY_FRM[i].load(Relaxed)).collect();
            let sg: Vec<i64> = posts::METEOR_SKY_SIG.iter().map(|a| a.load(Relaxed)).collect();
            let tot = posts::METEOR_SKY_TOT.load(Relaxed);
            let halo = posts::METEOR_SKY_HALO.load(Relaxed);
            sb.push_str(&format!("\n  [诊断] 注入像素按帧序 (全部): {:?}", all));
            sb.push_str(&format!("\n  [诊断] 天空级注入 {} px 按帧序: {:?}", tot, sky));
            sb.push_str(&format!(
                "\n  [诊断] 天空级注入的超出量 (σ: <10 / 10–15 / 15–25 / 25–50 / ≥50): {:?}; 位于星点 3 倍光晕内: {} ({:.1}%)",
                sg,
                halo,
                if tot > 0 { 100.0 * halo as f64 / tot as f64 } else { 0.0 }
            ));
        }
        sb.push_str(&format!(
            "\n  其中参考帧 (帧序 0, 未经重采样) 单独: 全图 {} / 下 1/3 {}",
            posts::METEOR_FRM_ALL[0].load(Relaxed),
            posts::METEOR_FRM_BOT[0].load(Relaxed)
        ));
    }
    if changed[2] > 0 {
        sb.push_str(&format!(
            "; 弱信号通道 {} 段 (候选 {}, 注入 {} px)",
            changed[2], changed[4], changed[1]
        ));
        if changed[3] > 0 {
            sb.push_str(&format!(", 另有 {} 段未通过线状检验", changed[3]));
        }
    }
    sb.push('\n');
    sb
}

pub(super) fn purity_summary(opt: &LinOptions, acc: &LAccum) -> String {
    if !opt.purity {
        return "纯净处理: 关闭\n".to_string();
    }
    let mut sb = String::from("纯净处理: 已开启 (sigma 截断平均");
    if acc.clip_applied {
        // v68.60 B-07: 明示实际拒绝路径与样本计数, 不静默。
        let total = acc.reject_kept + acc.reject_rejected;
        let rej_pct = if total > 0 {
            100.0 * acc.reject_rejected as f64 / total as f64
        } else {
            0.0
        };
        sb.push_str(&format!(
            " · 两遍法已执行 · 拒绝路径 {} · 样本保留 {} / 拒绝 {} ({:.2}%)",
            if acc.reject_path.is_empty() { "unknown" } else { &acc.reject_path },
            acc.reject_kept, acc.reject_rejected, rej_pct
        ));
    } else if opt.fast {
        sb.push_str(" · 快速模式: 已跳过截断第二遍");
    } else if acc.valid < 4 {
        sb.push_str(" · 帧数 <4 未做截断");
    }
    sb.push_str(", 背景平滑, 背景拉平)\n");
    sb
}

pub(super) fn mw_summary(opt: &LinOptions) -> String {
    match opt.mw_enhance {
        MW_STANDARD => "银河增强: 标准 (线性背景层多尺度提取)\n".to_string(),
        MW_STRONG => "银河增强: 强 (线性背景层多尺度提取)\n".to_string(),
        _ => "银河增强: 关闭\n".to_string(),
    }
}

pub(super) fn enhance_summary(mode: i32) -> String {
    match mode {
        ENHANCE_OFF => "深空增强: 关闭 (自然调色)\n".to_string(),
        ENHANCE_STRONG => "深空增强: 强 (线性黑位 + 星点锐化)\n".to_string(),
        _ => "深空增强: 自然 (线性黑位 + 轻锐化)\n".to_string(),
    }
}

/// 对齐残差超过 max(2.5×中位, 0.6 px) 的帧。
pub(super) fn meteor_skip_frames(infos: &[FrameInfo]) -> Vec<i32> {
    let limit = (median_residual(infos) * 2.5).max(0.6);
    infos
        .iter()
        .filter(|fi| fi.ok && fi.median_residual > limit)
        .map(|fi| fi.index)
        .collect()
}

pub(super) fn copy_f32_plane(st: &mut BandStore, from: i32, to: i32, w: i32, h: i32) -> LRes<()> {
    let mut buf = vec![0f32; (w * 128) as usize];
    for y0 in (0..h).step_by(128) {
        let rows = 128.min(h - y0);
        let n = (rows * w) as usize;
        st.read_band_f(from, y0, &mut buf[..n], rows).map_err(|e| e.to_string())?;
        st.write_band_f(to, y0, &buf[..n], rows).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn median_residual(infos: &[FrameInfo]) -> f64 {
    let mut rs: Vec<f64> = infos
        .iter()
        .filter(|fi| fi.ok && !fi.median_residual.is_nan())
        .map(|fi| fi.median_residual)
        .collect();
    if rs.is_empty() {
        return -1.0;
    }
    rs.sort_by(|a, b| a.total_cmp(b));
    rs[rs.len() / 2]
}

pub(super) fn report(prog: &mut Prog, done: i32, total: i32, text: &str) {
    crate::progress::check();
    crate::progress::new_stage();
    prog(done, total, text);
}
