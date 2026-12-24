//! 取消标志与总进度。
//!
//! 引擎的长循环调用 [`check`] / [`tick`], 取消请求在一个条带内生效;
//! JNI 层用 [`Overall`] 把 "阶段文案 + 阶段内进度" 换算成整个任务的千分比。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

static ABORT: AtomicBool = AtomicBool::new(false);
static DONE: AtomicU32 = AtomicU32::new(0);
static TOTAL: AtomicU32 = AtomicU32::new(0);
/// 引擎自己按工作单元计数 (线性引擎); 否则用回调的 done/total。
static MANAGED: AtomicBool = AtomicBool::new(false);

pub fn reset() {
    ABORT.store(false, Relaxed);
    MANAGED.store(false, Relaxed);
    begin(0);
}

pub fn request_abort() {
    ABORT.store(true, Relaxed);
}

pub fn aborted() -> bool {
    ABORT.load(Relaxed)
}

/// 已请求取消则展开调用栈 (不返回)。
pub fn check() {
    if aborted() {
        crate::cancel_unwind();
    }
}

/// 进入新阶段: 清掉上一阶段的计数, 避免新阶段一开始就显示成已完成。
pub fn new_stage() {
    MANAGED.store(true, Relaxed);
    begin(0);
}

/// 开始一个可计数的阶段。
pub fn begin(total: usize) {
    DONE.store(0, Relaxed);
    TOTAL.store(total.min(u32::MAX as usize) as u32, Relaxed);
}

/// 完成一个工作单元 (同时检查取消)。
pub fn tick() {
    check();
    DONE.fetch_add(1, Relaxed);
}

/// (阶段文案前缀, 起点千分比, 终点千分比)。权重按实测分阶段耗时估定。
const STAGES: &[(&str, i32, i32)] = &[
    ("正在检测", 0, 200),
    ("正在对齐", 200, 340),
    ("正在累加", 340, 560),
    ("正在做 sigma", 560, 780),
    ("正在融合流星", 780, 810),
    ("正在去除光污染", 810, 840),
    ("正在合成冻结", 830, 850),
    ("正在拉平", 850, 870),
    ("正在增强", 870, 890),
    ("正在做彩噪", 890, 920),
    ("正在做降噪", 920, 940),
    ("正在做最终调色", 940, 960),
    ("正在做质量自检", 960, 990),
];

/// 总进度换算器; 保证不回退, 完成前最多 99%。
#[derive(Default)]
pub struct Overall {
    last: i32,
}

impl Overall {
    pub fn map(&mut self, done: i32, total: i32, text: &str) -> (i32, i32) {
        if let Some(&(name, lo, hi)) = STAGES.iter().find(|s| text.starts_with(s.0)) {
            let (t, d) = (TOTAL.load(Relaxed), DONE.load(Relaxed));
            let by_msg = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            let frac = if name == "正在对齐" {
                by_msg
            } else if t > 0 {
                d as f32 / t as f32
            } else if !MANAGED.load(Relaxed) || (name == "正在检测" && done < total) {
                by_msg
            } else {
                0.0
            };
            let v = lo + ((hi - lo) as f32 * frac.clamp(0.0, 1.0)) as i32;
            self.last = self.last.max(v);
        }
        (self.last, 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overall_progress_never_goes_backwards_or_reaches_full() {
        let mut o = Overall::default();
        let mut prev = 0;
        for (d, t, s) in [
            (0, 95, "正在检测星点…"),
            (95, 95, "正在检测第 95 / 95 张星点…"),
            (1, 95, "正在对齐星点…"),
            (95, 95, "正在累加线性帧…"),
            (95, 95, "正在做 sigma 截断第二遍…"),
            (95, 95, "正在融合流星…"),
            (95, 95, "正在做最终调色…"),
            (95, 95, "正在做质量自检…"),
        ] {
            let (v, full) = o.map(d, t, s);
            assert!(v >= prev && v < full, "{s}: {v}");
            prev = v;
        }
        // 帧数跑满的后期阶段不再显示 100%
        assert!(prev >= 900);
    }
}
