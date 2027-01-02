//! 对齐相位 (多锚点救援)。

use super::*;

// ================= 对齐相位 (多锚点救援) =================

pub(super) struct LPending {
    pub(super) index: i32,
    pub(super) align_stars: Vec<Star>,
    pub(super) direct_tried: bool,
    pub(super) chained: bool,
    pub(super) anchor_index: i32,
    pub(super) tried_anchors: HashSet<i32>,
    /// 失败诊断 (仅用于"跳过原因"文案): 直接对齐 0=未试 1=无拟合 2=拟合未过验收门。
    pub(super) direct_state: u8,
    /// 与锚点两两匹配失败的次数 / 两两成功但链式合成未过验收门的次数。
    pub(super) pair_fail: u32,
    pub(super) comp_reject: u32,
    /// 最近一次直接拟合 / 链式合成被验收门拒绝的原因 (含实测值与门限)。
    pub(super) direct_reject: Option<String>,
    pub(super) comp_reject_why: Option<String>,
}

pub(super) struct LAnchor {
    pub(super) index: i32,
    pub(super) stars: Vec<Star>,
    pub(super) tf: Option<Transform>, // 参考帧为 None (恒等)
}

#[derive(Clone)]
pub struct LPlan {
    pub index: i32,
    pub tf: Option<Transform>,
    pub gate_stars: Vec<Star>,
    /// v3.1.4: 逐帧低频色度归一化的校正格 (参考系坐标, 两通道
    /// (R−G, B−G) 差面, 已平滑+鲁棒钳制); 累加 warp 后逐像素扣减。
    pub chroma_corr: Option<[Vec<f32>; 2]>,
    /// 帧质量权重 (默认 1.0, 乘在每像素累加权重上; 1.0 时与基线逐位一致)。
    pub qw: f32,
    /// 混合曝光匹配乘数 (线性域)。
    pub gain: f32,
    /// 逐帧逐通道加性背景偏移 (线性域, 默认 0)。
    pub off: [f32; 3],
}

/// 每个待对齐帧最多尝试的救援锚点数。失败的一次两两配对在 3072×4096 / 870 星的合成数据上
/// 约 1.9 s（主机 release；手机更慢），成功的只要 0.04 s。95 帧序列里晚期帧若逐个试遍全部
/// 已对齐锚点，每帧要几分钟（v67.4.5 真机 95 帧卡在“正在对齐星点”十几分钟）。
/// 离该帧最近的 12 个已对齐帧已经配不上，更远的锚点基本不会配上。
pub(super) const MAX_RESCUE_ANCHORS: usize = 12;

/// 从候选锚点序号里挑出“离目标帧最近”且不超过剩余额度的那些。
pub(super) fn nearest_anchor_budget(mut idx: Vec<i32>, target: i32, already_tried: usize, cap: usize) -> Vec<i32> {
    let remaining = cap.saturating_sub(already_tried);
    idx.sort_by_key(|&i| ((i - target).abs(), i));
    idx.truncate(remaining);
    idx
}

/// 并行配准的固定批量。
pub(super) const ALIGN_BATCH: usize = 4;

pub(super) fn align_batch(
    batch: &mut [LPending],
    anchors: &[LAnchor],
    ref_align: &[Star],
    w: i32,
    h: i32,
    use_corr: bool,
) -> Vec<Option<Transform>> {
    let one = move |p: &mut LPending| {
        let mut tick = |_: usize| crate::progress::check();
        try_align(p, anchors, ref_align, w, h, use_corr, &mut tick)
    };
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    if cores == 1 || batch.len() == 1 {
        return batch.iter_mut().map(one).collect();
    }
    std::thread::scope(|sc| {
        let handles: Vec<_> = batch
            .iter_mut()
            .map(|p| {
                std::thread::Builder::new()
                    .stack_size(16 * 1024 * 1024)
                    .spawn_scoped(sc, move || one(p))
                    .expect("无法创建配准线程")
            })
            .collect();
        handles
            .into_iter()
            .map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

pub(super) fn try_align(
    p: &mut LPending,
    anchors: &[LAnchor],
    ref_align: &[Star],
    w: i32,
    h: i32,
    use_corr: bool,
    tick: &mut dyn FnMut(usize),
) -> Option<Transform> {
    if p.align_stars.len() < 6 {
        return None;
    }
    if !p.direct_tried {
        p.direct_tried = true;
        p.direct_state = 1;
        let direct = align_refined(ref_align, &p.align_stars, w, h, use_corr);
        if direct.is_none() {
            p.direct_reject = crate::aligner::take_last_reject();
        }
        if let Some(tf) = direct {
            // v3.1 修复: 规划验收门 — 不过门不采用, 继续走救援路径 (§17.6)。
            p.direct_state = 2;
            match transform_reject_reason(&tf, ref_align.len(), p.align_stars.len()) {
                None => {
                    p.chained = false;
                    p.anchor_index = -1;
                    return Some(tf);
                }
                Some(why) => p.direct_reject = Some(why),
            }
        }
    }
    // v3.1 修复: 救援锚按其自身采用拟合的质量排序 (全星表校验中位误差
    // 升序 → 星对数降序 → 距离升序), 不再只按距离取首个成功; 自身未过
    // 验收门的锚不得作种子 (防 _65_ 式毒化链, §17.1)。
    let mut cand: Vec<&LAnchor> = anchors
        .iter()
        .filter(|a| {
            a.index != 0
                && !p.tried_anchors.contains(&a.index)
                && a.tf
                    .as_ref()
                    .map_or(false, |t| accept_transform(t, ref_align.len(), a.stars.len()))
        })
        .collect();
    {
        let keep: HashSet<i32> = nearest_anchor_budget(
            cand.iter().map(|a| a.index).collect(),
            p.index,
            p.tried_anchors.len(),
            MAX_RESCUE_ANCHORS,
        )
        .into_iter()
        .collect();
        cand.retain(|a| keep.contains(&a.index));
    }
    cand.sort_by(|a, b| {
        let ta = a.tf.as_ref().unwrap();
        let tb = b.tf.as_ref().unwrap();
        let ord = ta.val_median.total_cmp(&tb.val_median);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
        let ord = tb.pair_count.cmp(&ta.pair_count);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
        let da = (a.index - p.index).abs();
        let db = (b.index - p.index).abs();
        if da != db {
            da.cmp(&db)
        } else {
            b.index.cmp(&a.index)
        }
    });
    for a in cand {
        // v67.4.5: 每次尝试锚点前通知进度（同时是取消检查点）。此前整个对齐相位只报一次
        // “正在对齐星点…”，失败帧逐个尝试大量锚点时界面长时间停在 1% 且无法取消。
        tick(p.tried_anchors.len());
        p.tried_anchors.insert(a.index);
        let pair_tf = match align_refined(&a.stars, &p.align_stars, w, h, use_corr) {
            Some(t) => t,
            None => {
                p.pair_fail += 1;
                continue;
            }
        };
        let init = PtMap::Comp(
            a.tf.clone().map(Box::new),
            Box::new(pair_tf),
        );
        let composed = align_with_init(ref_align, &p.align_stars, w, h, Some(init), use_corr);
        if composed.is_none() {
            p.comp_reject_why = crate::aligner::take_last_reject();
        }
        if let Some(tf) = composed {
            match transform_reject_reason(&tf, ref_align.len(), p.align_stars.len()) {
                None => {
                    p.chained = true;
                    p.anchor_index = a.index;
                    return Some(tf);
                }
                Some(why) => p.comp_reject_why = Some(why),
            }
        }
        p.comp_reject += 1;
    }
    None
}

/// 跳过原因的"为什么"部分: 区分"星点本身不足/直接拟合失败"与"邻帧能配上、
/// 但累计漂移使整体变换过不了验收门"(后者多见于序列末尾的帧, 不是云/树枝)。
pub(super) fn align_failure_hint(p: &LPending) -> String {
    if p.align_stars.len() < 6 {
        return format!("可用于对齐的星点仅 {} 颗，太少", p.align_stars.len());
    }
    let direct_owned;
    let direct: &str = match p.direct_state {
        1 => {
            direct_owned = match p.direct_reject.as_deref() {
                Some(why) => format!("与参考帧直接拟合失败（{}）", why),
                None => "与参考帧直接拟合失败".to_string(),
            };
            &direct_owned
        }
        2 => {
            direct_owned = format!(
                "与参考帧直接拟合未过验收门（{}）",
                p.direct_reject.as_deref().unwrap_or("原因未记录")
            );
            &direct_owned
        }
        _ => "未做直接拟合",
    };
    if p.pair_fail == 0 && p.comp_reject > 0 {
        format!(
            "{}；与 {} 个已对齐帧都能两两匹配，但链式合成到参考帧后没有得到可用结果（最近一次：{}）——这不是这张照片本身的问题，请看括号里的具体拒绝原因",
            direct,
            p.comp_reject,
            p.comp_reject_why.as_deref().unwrap_or("原因未记录")
        )
    } else if p.comp_reject == 0 && p.pair_fail > 0 {
        format!(
            "{}；与 {} 个已对齐帧两两匹配也失败——这张本身与其余帧差异大（云/树枝遮挡、跑焦、曝光差异或相机被碰动）",
            direct, p.pair_fail
        )
    } else {
        let tail = match (&p.comp_reject_why, p.comp_reject) {
            (Some(why), n) if n > 0 => format!("（合成后被拒的最近一次原因：{}）", why),
            _ => String::new(),
        };
        format!(
            "{}；与已对齐帧两两匹配失败 {} 次、两两成功但合成后未过验收门 {} 次{}",
            direct, p.pair_fail, p.comp_reject, tail
        )
    }
}
