//! 网格缩放 + BandStore 平面带读写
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
pub(crate) fn gs(v: f64) -> f64 {
    v * grid_scale() as f64
}
#[inline]
pub(crate) fn gsi(v: i32) -> i32 {
    (v as f32 * grid_scale()).round() as i32
}
/// σ1.2 高斯的网格缩放版 (scale=1 走原 gauss_blur12 逐字节)。
pub(crate) fn gauss12_scaled(src: &[f32], w: i32, h: i32) -> Vec<f32> {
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

pub(crate) fn luma_band(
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

