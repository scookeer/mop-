//! PostProcessS 的 Rust 移植: 在 BandStore 的 FP32 平面上做带式后处理。
//! 数学逐式对照 Java 版; 与 Java 的差异仅在平面用 FP32 原生存储
//! (Java 为 FP16 均值平面 + FP32 max 平面), 舍入差异 ~5e-4 相对量级。
//!
//! v6860 审计 Phase3-2 第5项拆分: 原单文件 posts.rs (7372 行) 按
//! 职责拆为子模块, 本文件全量重导出, crate::posts::* 公共路径
//! 与调用方零改动。SF_* 开关读取收敛于 params.rs 命名参数结构
//! (env 名只在该文件出现); 其余子模块零 std::env::var 直读。

use crate::store::SRes;

pub type PRes<T> = SRes<T>;

pub mod params;

mod background;
mod bgextract;
mod band;
mod chroma;
mod finish;
mod flatten;
mod meteor;
mod milkyway;
mod purity;
mod recon;
mod starshrink;
mod tone;

#[cfg(test)]
mod tests;

pub use background::*;
pub use bgextract::*;
pub use band::*;
pub use chroma::*;
pub use finish::*;
pub use flatten::*;
pub use meteor::*;
pub use milkyway::*;
pub use purity::*;
pub use recon::*;
pub use starshrink::*;
pub use tone::*;

// 跨子模块共用的 crate 内项 (原 posts.rs 私有项)。
pub(crate) use background::set_ds_dome_g;
pub(crate) use band::{gauss12_scaled, gs, gsi, luma_band};
pub(crate) use finish::{gauss_blur_sigma, tone_strip};
pub(crate) use meteor::find_root;
pub(crate) use milkyway::dilate_cross;
pub(crate) use tone::{LC_G_CAP_HI, LC_G_CAP_LO, LC_G_GAIN, LC_G_RADIUS};
// 仅单测引用 (tests.rs use crate::posts::*)。
#[cfg(test)]
pub(crate) use background::edge_sample_stride;
#[cfg(test)]
pub(crate) use chroma::chroma_blur_worker_limit;
#[cfg(test)]
pub(crate) use meteor::principal_axis_aspect;
#[cfg(test)]
pub(crate) use milkyway::dilate_disk;
#[cfg(test)]
pub(crate) use recon::clean_spikes_s_reference;
#[cfg(test)]
pub(crate) use tone::adaptive_tone_ratios;
#[cfg(test)]
pub(crate) use crate::post::{box_blur, WEAK_MIN_ASPECT};
#[cfg(test)]
pub(crate) use crate::store::BandStore;
#[cfg(test)]
pub(crate) use milkyway::{sector_median_ref, soft_strip};
