//! linear 模块单元测试。

use super::*;

#[cfg(test)]
mod band_input_guard_tests {
    use super::{checked_band_len, validate_temp_frame_file};

    #[test]
    fn band_guard_rejects_invalid_ranges_and_short_planes() {
        let plane = vec![0.0f32; 16];
        assert!(checked_band_len(4, 4, -1, 2, &plane, &plane, &plane, "test").is_err());
        assert!(checked_band_len(4, 4, 2, 2, &plane, &plane, &plane, "test").is_err());
        assert!(checked_band_len(4, 4, 0, 5, &plane, &plane, &plane, "test").is_err());
        assert!(checked_band_len(4, 4, 0, 2, &plane[..7], &plane, &plane, "test").is_err());
    }

    #[test]
    fn mixed_source_rejects_read_before_begin_and_invalid_indices() {
        use super::{FrameKind, LinearSource, MixedSource};
        let mut source = MixedSource::new(
            vec![FrameKind::Argb(std::path::PathBuf::from("not-opened.argb"), None, 0)],
            false,
        ).unwrap();
        let mut r = vec![0.0f32; 1];
        let mut g = vec![0.0f32; 1];
        let mut b = vec![0.0f32; 1];
        assert!(source.read_band(0, 1, &mut r, &mut g, &mut b).unwrap_err().contains("未 begin_frame"));
        assert!(source.begin_frame(-1).unwrap_err().contains("索引越界"));
        assert!(source.begin_band_frame(1, 0, 1).unwrap_err().contains("索引越界"));
    }

    #[test]
    fn failed_begin_invalidates_previous_temp_frame() {
        use super::{ArgbLinSource, F16Source, LinearSource};
        let unique = format!("starstack-v67-stale-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let f16_path = std::env::temp_dir().join(format!("{}.f16", unique));
        let argb_path = std::env::temp_dir().join(format!("{}.argb", unique));
        std::fs::write(&f16_path, vec![0u8; 2 * 2 * 6]).unwrap();
        std::fs::write(&argb_path, vec![0u8; 2 * 2 * 4]).unwrap();
        let mut r = vec![0.0f32; 4];
        let mut g = vec![0.0f32; 4];
        let mut b = vec![0.0f32; 4];

        let mut f16 = F16Source::new(vec![f16_path.clone()], 2, 2);
        f16.begin_frame(0).unwrap();
        assert!(f16.begin_frame(-1).is_err());
        assert!(f16.read_band(0, 1, &mut r, &mut g, &mut b).unwrap_err().contains("未 begin"));

        let mut argb = ArgbLinSource::new(vec![argb_path.clone()], 2, 2);
        argb.begin_frame(0).unwrap();
        assert!(argb.begin_frame(-1).is_err());
        assert!(argb.read_band(0, 1, &mut r, &mut g, &mut b).unwrap_err().contains("未 begin"));

        let _ = std::fs::remove_file(f16_path);
        let _ = std::fs::remove_file(argb_path);
    }

    #[test]
    fn temp_frame_guard_reports_truncated_file() {
        let path = std::env::temp_dir().join(format!(
            "starstack-v67-temp-short-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::write(&path, [0u8; 15]).unwrap();
        let error = validate_temp_frame_file(&path, 2, 2, 4, "ARGB", 3).unwrap_err();
        assert!(error.contains("第 4 帧文件不完整"));
        assert!(error.contains(&path.display().to_string()));
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod statvfs_size_tests {
    use super::statvfs_available_bytes;

    #[test]
    fn free_space_conversion_saturates_instead_of_wrapping() {
        assert_eq!(statvfs_available_bytes(100, 4096), 409_600);
        assert_eq!(statvfs_available_bytes(u64::MAX, 16_384), i64::MAX);
    }
}

#[cfg(test)]
mod stack_dimension_guard_tests {
    use super::checked_stack_pixels;

    #[test]
    fn accepts_normal_dimensions() {
        assert_eq!(checked_stack_pixels(6000, 4000).unwrap(), 24_000_000);
    }

    #[test]
    fn rejects_non_positive_and_overflowing_dimensions() {
        assert!(checked_stack_pixels(0, 10).is_err());
        assert!(checked_stack_pixels(10, -1).is_err());
        assert!(checked_stack_pixels(i32::MAX, 2).is_err());
    }
}

#[cfg(test)]
mod v37_accum_memory_budget_tests {
    use super::{accum_worker_limit, sigma_worker_limit};

    #[test]
    fn wide_images_reduce_accum_workers() {
        let budget = 256u64 * 1024 * 1024;
        assert_eq!(accum_worker_limit(8, 4000, budget), 3);
        assert_eq!(accum_worker_limit(8, 8000, budget), 2);
        assert_eq!(accum_worker_limit(8, 16000, budget), 1);
    }


    #[test]
    fn sigma_pass_reduces_workers_for_wide_images() {
        let budget = 96u64 * 1024 * 1024;
        assert_eq!(sigma_worker_limit(8, 4000, budget), 1);
        assert_eq!(sigma_worker_limit(8, 1000, budget), 4);
        assert_eq!(sigma_worker_limit(8, 0, budget), 1);
    }

    #[test]
    fn sigma_pass_keeps_one_worker_under_tiny_budget() {
        assert_eq!(sigma_worker_limit(8, 8000, 1), 1);
        assert_eq!(sigma_worker_limit(2, 100, 1024 * 1024 * 1024), 2);
    }

    #[test]
    fn memory_budget_never_disables_single_worker_or_exceeds_request() {
        assert_eq!(accum_worker_limit(8, 8000, 1), 1);
        assert_eq!(accum_worker_limit(2, 1000, 1024 * 1024 * 1024), 2);
        assert_eq!(accum_worker_limit(8, 0, 1024 * 1024 * 1024), 1);
    }
}

#[cfg(test)]
mod fade_tests {
    use super::*;

    #[test]
    fn exclude_discs_scale_and_orientation_check() {
        let d = exclude_discs_abs(&[(0.5, 0.25, 0.1)], 0.75, 3072, 4096);
        assert_eq!(d.len(), 1);
        assert!((d[0].0 - 1536.0).abs() < 1e-3 && (d[0].1 - 1024.0).abs() < 1e-3 && (d[0].2 - 307.2).abs() < 1e-3);
        // 预览横向 (宽高比 1.33) 而引擎竖向 (0.75): 方向不一致 → 忽略
        assert!(exclude_discs_abs(&[(0.5, 0.5, 0.1)], 1.3333, 3072, 4096).is_empty());
        // 不检查 (0) 与越界点
        assert_eq!(exclude_discs_abs(&[(0.5, 0.5, 0.1), (1.5, 0.5, 0.1)], 0.0, 3072, 4096).len(), 1);
    }

    #[test]
    fn trail_fade_factor_levels() {
        assert_eq!(trail_fade_factor(0, 66), 1.0);
        assert_eq!(trail_fade_factor(1, 2), 1.0);
        let (a, b, c) = (trail_fade_factor(1, 64), trail_fade_factor(2, 64), trail_fade_factor(3, 64));
        assert!(a > b && b > c && c > 0.8 && a < 1.0, "{} {} {}", a, b, c);
        // 尾长 ≈ τ: level 2, n=64 → τ=16
        assert!((1.0 / (1.0 - b) - 16.0).abs() < 1e-3);
    }

    #[test]
    fn trail_input_diagnostics_count_ranges_without_changing_samples() {
        let mut d = TrailInputDiagnostics::default();
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.25, 0.0, 0.75, 1.25, 2.0] {
            d.observe(value);
        }
        assert_eq!(d.invalid_samples, 3);
        assert_eq!(d.negative_samples, 1);
        assert_eq!(d.above_one_samples, 2);
        assert_eq!(d.max_finite_sample, 2.0);
    }

    #[test]
    fn trail_input_diagnostics_handle_empty_and_all_invalid_input() {
        let empty = TrailInputDiagnostics::default();
        assert_eq!(empty.invalid_samples, 0);
        assert_eq!(empty.max_finite_sample, 0.0);
        let mut d = TrailInputDiagnostics::default();
        d.observe(f32::NAN);
        d.observe(f32::NEG_INFINITY);
        assert_eq!(d.invalid_samples, 2);
        assert_eq!(d.max_finite_sample, 0.0);
    }

    #[test]
    fn trail_accumulation_preserves_finite_max_blend() {
        assert_eq!(trail_accumulate_value(10.0, 8.0, 0.9), 9.0);
        assert_eq!(trail_accumulate_value(10.0, 12.0, 0.9), 12.0);
        assert_eq!(trail_accumulate_value(0.0, 4.0, 1.0), 4.0);
    }

    #[test]
    fn trail_accumulation_rejects_non_finite_samples() {
        assert_eq!(trail_accumulate_value(5.0, f32::NAN, 0.8), 4.0);
        assert_eq!(trail_accumulate_value(5.0, f32::INFINITY, 0.8), 4.0);
        assert_eq!(trail_accumulate_value(f32::NAN, 3.0, 0.8), 3.0);
        assert_eq!(trail_accumulate_value(5.0, 3.0, f32::NAN), 5.0);
    }

    #[test]
    fn trail_accumulation_bounds_fade_factor() {
        assert_eq!(trail_accumulate_value(10.0, 0.0, 2.0), 10.0);
        assert_eq!(trail_accumulate_value(10.0, 0.0, -1.0), 0.0);
    }
}

#[cfg(test)]
mod dng_cache_tests {
    use super::*;

    fn entry(tag: u16, ty: u16, count: u32, data: Vec<u8>) -> (u16, u16, u32, Vec<u8>) {
        (tag, ty, count, data)
    }
    fn u16s(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    fn u32s(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn missing_dng_input_reports_frame_number_and_path() {
        let missing = std::env::temp_dir().join(format!(
            "starstack-v67-missing-dng-{}-{}.dng",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let error = DngSource::new(vec![missing.clone()], false).err().unwrap();
        assert!(error.contains("DNG 第 1 帧"));
        assert!(error.contains(&missing.display().to_string()));
    }

    #[test]
    fn mixed_source_rejects_empty_input_without_panicking() {
        let error = MixedSource::new(Vec::new(), false).err().unwrap();
        assert!(error.contains("至少需要一张"));
    }

    #[test]
    fn dng_source_rejects_mixed_supported_canvas_sizes() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("starstack-v67-dng-size-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let first = root.join("first.dng");
        let second = root.join("second.dng");
        std::fs::write(&first, make_dng(80, 96, 1)).unwrap();
        std::fs::write(&second, make_dng(96, 80, 2)).unwrap();
        let error = DngSource::new(vec![first.clone(), second.clone()], false)
            .err()
            .expect("different RAW canvas sizes must be rejected");
        assert!(error.contains("第 2 帧尺寸不一致"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mixed_source_transposed_canvas_ok_aspect_mismatch_rejected() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("starstack-v67-mixed-size-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let raw = root.join("raw.dng");
        std::fs::write(&raw, make_dng(80, 96, 3)).unwrap();
        let mut source = MixedSource::new(
            vec![FrameKind::Argb(root.join("preview.argb"), None, 0), FrameKind::Dng(raw)],
            false,
        ).unwrap();
        // 转置画布 (竖/横混选) 现允许旋转归一, 不再报错
        assert!(source.set_canvas(96, 80).is_ok());
        // 宽高比真不一致仍由质量门控明确报错并指明帧序
        let error = source.set_canvas(100, 80).unwrap_err();
        assert!(error.contains("宽高比"), "{error}");
        assert!(source.set_canvas(80, 96).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    /// 最小的无压缩 16 位 RGGB DNG (小端, 条带), 含几个热像素。
    pub fn make_dng(w: u32, h: u32, seed: u32) -> Vec<u8> {
        let mut px = vec![0u16; (w * h) as usize];
        let mut st = seed.wrapping_mul(2654435761).wrapping_add(12345);
        for v in px.iter_mut() {
            st = st.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = 1000 + ((st >> 16) % 3000) as u16;
        }
        for k in 0..6u32 {
            let i = ((k * 977 + seed * 131) % (w * h)) as usize;
            px[i] = 60000;
        }
        make_dng_px(w, h, &px)
    }

    /// 由给定 RGGB 像素构造最小无压缩 16 位 DNG (黑电平 1000)。
    pub fn make_dng_px(w: u32, h: u32, px: &[u16]) -> Vec<u8> {
        make_dng_px_ori(w, h, px, 1)
    }

    pub fn make_dng_px_ori(w: u32, h: u32, px: &[u16], ori: u16) -> Vec<u8> {
        assert_eq!(px.len(), (w * h) as usize);
        let rps = 16u32;
        let nstrips = (h + rps - 1) / rps;
        let n_entries = 17usize;
        let ifd_len = 2 + n_entries * 12 + 4;
        let strip_base = 8 + ifd_len;
        let data_base = strip_base + (w * h * 2) as usize;
        let offs: Vec<u32> = (0..nstrips).map(|i| (strip_base as u32) + i * rps * w * 2).collect();
        let cnts: Vec<u32> = (0..nstrips)
            .map(|i| (rps.min(h - i * rps)) * w * 2)
            .collect();
        let mut ents = vec![
            entry(256, 4, 1, u32s(&[w])),
            entry(257, 4, 1, u32s(&[h])),
            entry(258, 3, 1, u16s(&[16])),
            entry(259, 3, 1, u16s(&[1])),
            entry(262, 3, 1, u16s(&[32803])),
            entry(273, 4, nstrips, u32s(&offs)),
            entry(274, 3, 1, u16s(&[ori])),
            entry(277, 3, 1, u16s(&[1])),
            entry(278, 4, 1, u32s(&[rps])),
            entry(279, 4, nstrips, u32s(&cnts)),
            entry(33421, 3, 2, u16s(&[2, 2])),
            entry(33422, 1, 4, vec![0, 1, 1, 2]),
            entry(50706, 1, 4, vec![1, 4, 0, 0]),
            entry(50714, 3, 1, u16s(&[1000])),
            entry(50717, 4, 1, u32s(&[65535])),
        ];
        let rat = |v: &[(u32, u32)]| -> Vec<u8> { v.iter().flat_map(|(n, d)| u32s(&[*n, *d])).collect() };
        ents.push(entry(50728, 5, 3, rat(&[(1, 2), (1, 1), (3, 4)])));
        let cm: Vec<(u32, u32)> = [1u32, 0, 0, 0, 1, 0, 0, 0, 1].iter().map(|&x| (x, 1)).collect();
        ents.push(entry(50721, 5, 9, rat(&cm)));
        ents.sort_by_key(|e| e.0);
        assert_eq!(ents.len(), n_entries);
        let mut out = Vec::new();
        out.extend_from_slice(&[b'I', b'I', 42, 0]);
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&(n_entries as u16).to_le_bytes());
        let mut blobs: Vec<u8> = Vec::new();
        for (tag, ty, cnt, data) in &ents {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&cnt.to_le_bytes());
            if data.len() <= 4 {
                let mut v = data.clone();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                let off = (data_base + blobs.len()) as u32;
                out.extend_from_slice(&off.to_le_bytes());
                blobs.extend_from_slice(data);
                if blobs.len() % 2 == 1 {
                    blobs.push(0);
                }
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(out.len(), strip_base);
        out.extend_from_slice(&u16s(px));
        out.extend_from_slice(&blobs);
        out
    }

    #[test]
    fn synthetic_dng_probes_and_cache_matches_direct_decode() {
        let dir = std::env::temp_dir().join(format!("sf_cache_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (96u32, 80u32);
        let mut paths = Vec::new();
        for i in 0..2u32 {
            let f = dir.join(format!("f{}.dng", i));
            std::fs::write(&f, make_dng(w, h, i + 1)).unwrap();
            paths.push(f);
        }
        let mut plain = DngSource::new(paths.clone(), true).unwrap();
        assert!(plain.probes[0].supported, "合成 DNG 未通过探测: {:?}", plain.probes[0].reason);
        let mut cached = DngSource::new(paths.clone(), true).unwrap();
        cached.enable_cache(&dir, "t1");
        // 整帧解码一次 (检测段) 写缓存
        for i in 0..2 {
            cached.begin_frame(i).unwrap();
            cached.end_frame();
        }
        assert!(dir.join("sfbayer_t1_0.u16").exists() && dir.join("sfbayer_t1_1.u16").exists());
        // 分带读取: 缓存路径 == 直接解码路径 (含热像素过滤)
        let bands = [(0, 16), (16, 48), (48, 80), (0, 80)];
        for i in 0..2 {
            for &(y0, y1) in &bands {
                let n = ((y1 - y0) * 96) as usize;
                let (mut a, mut b, mut c) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
                let (mut a2, mut b2, mut c2) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
                plain.begin_band_frame(i, y0, y1).unwrap();
                plain.read_band(y0, y1, &mut a, &mut b, &mut c).unwrap();
                plain.end_frame();
                cached.begin_band_frame(i, y0, y1).unwrap();
                cached.read_band(y0, y1, &mut a2, &mut b2, &mut c2).unwrap();
                cached.end_frame();
                assert!(a == a2 && b == b2 && c == c2, "帧 {} 带 {}..{} 缓存与直接解码不一致", i, y0, y1);
            }
        }
        // 缓存被截断时自动回退, 结果不变
        std::fs::write(dir.join("sfbayer_t1_0.u16"), [1u8, 2, 3]).unwrap();
        let n = (80 * 96) as usize;
        let (mut a, mut b, mut c) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        let (mut a2, mut b2, mut c2) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        plain.begin_band_frame(0, 0, 80).unwrap();
        plain.read_band(0, 80, &mut a, &mut b, &mut c).unwrap();
        cached.begin_band_frame(0, 0, 80).unwrap();
        cached.read_band(0, 80, &mut a2, &mut b2, &mut c2).unwrap();
        assert!(a == a2 && b == b2 && c == c2, "回退路径结果不一致");
        cached.clear_cache();
        assert!(!dir.join("sfbayer_t1_1.u16").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }



}


/// 断点续算端到端 (主机): 在不同进度点取消, 用同一检查点目录重跑, 结果必须与不中断
/// 的一次运行逐像素一致。用带星点的合成 DNG, 单线程以保证确定性。
#[cfg(test)]
mod checkpoint_e2e_tests {
    use super::dng_cache_tests::make_dng_px;
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    const W: u32 = 512;
    const H: u32 = 384;
    const NF: usize = 4;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as f64) / ((1u64 << 31) as f64)
        }
    }

    fn star_frames() -> Vec<Vec<u16>> {
        let mut r = Lcg(7);
        let stars: Vec<(f64, f64, f64)> = (0..90)
            .map(|_| (40.0 + r.next() * (W as f64 - 120.0), 40.0 + r.next() * (H as f64 - 120.0), 6000.0 + r.next() * 24000.0))
            .collect();
        (0..NF)
            .map(|k| {
                let (dx, dy) = (k as f64 * 1.7, -(k as f64) * 1.2);
                let mut noise = Lcg(100 + k as u64);
                let mut px: Vec<u16> = (0..(W * H) as usize)
                    .map(|_| (1000.0 + 450.0 + (noise.next() + noise.next() + noise.next() - 1.5) * 60.0) as u16)
                    .collect();
                for &(sx, sy, amp) in &stars {
                    let (cx, cy) = (sx + dx, sy + dy);
                    for y in (cy as i32 - 7)..=(cy as i32 + 7) {
                        for x in (cx as i32 - 7)..=(cx as i32 + 7) {
                            if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
                                continue;
                            }
                            let d2 = (x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2);
                            let v = amp * (-d2 / (2.0 * 1.7 * 1.7)).exp();
                            let p = &mut px[(y as u32 * W + x as u32) as usize];
                            *p = (*p as f64 + v).min(65000.0) as u16;
                        }
                    }
                }
                px
            })
            .collect()
    }

    enum Outcome {
        Done { img: Vec<i32>, calls: usize },
        Cancelled { journal_existed: bool },
    }

    fn run(paths: &[PathBuf], tmp: &std::path::Path, ckpt: Option<&std::path::Path>, cancel_after: Option<usize>) -> Outcome {
        let mut src = DngSource::new(paths.to_vec(), true).unwrap();
        let mut opt = LinOptions::default();
        opt.mode = MODE_SKY;
        opt.temp_dir = tmp.to_path_buf();
        opt.threads = 1;
        opt.threads_decode = 1;
        opt.selfcheck = false;
        if let Some(c) = ckpt {
            opt.checkpoint_dir = Some(c.to_path_buf());
            opt.checkpoint_fingerprint = "ab".repeat(32);
            opt.checkpoint_interval_secs = 0; // 测试里每批都存, 覆盖阶段中途续跑
        }
        let journal = ckpt.map(crate::linear_checkpoint_bundle::journal_path_in);
        let mut calls = 0usize;
        let mut journal_existed = false;
        let result = {
            let mut prog = |_d: i32, _t: i32, _s: &str| {
                calls += 1;
                if cancel_after.map_or(false, |n| calls >= n) {
                    journal_existed = journal.as_ref().map_or(false, |j| j.exists());
                    crate::cancel_unwind();
                }
            };
            catch_unwind(AssertUnwindSafe(|| stack(&mut src, &opt, &mut prog)))
        };
        match result {
            Err(payload) => {
                assert!(crate::classify_panic(payload.as_ref()).is_ok(), "非取消的 panic");
                Outcome::Cancelled { journal_existed }
            }
            Ok(r) => {
                let r = r.expect("堆栈应成功");
                let store = r.store.as_ref().unwrap();
                let mut img = vec![0i32; (W * H) as usize];
                store.read_band_i(r.argb_plane, 0, &mut img, H as i32).unwrap();
                Outcome::Done { img, calls }
            }
        }
    }

    #[test]
    fn cancel_then_resume_matches_uninterrupted_run() {
        let root = std::env::temp_dir().join(format!("starstack-ckpt-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let paths: Vec<PathBuf> = star_frames()
            .iter()
            .enumerate()
            .map(|(i, px)| {
                let p = root.join(format!("f{}.dng", i));
                std::fs::write(&p, make_dng_px(W, H, px)).unwrap();
                p
            })
            .collect();

        let (baseline, total) = match run(&paths, &root, None, None) {
            Outcome::Done { img, calls } => (img, calls),
            _ => unreachable!(),
        };
        assert!(total > 6, "进度回调过少 ({}), 取消点无从选取", total);

        // 开着检查点但不中断: 产物不能因检查点而改变
        let c0 = root.join("ck_plain");
        match run(&paths, &root, Some(&c0), None) {
            Outcome::Done { img, .. } => assert!(img == baseline, "启用检查点后结果与基线不同"),
            _ => unreachable!(),
        }

        // 在若干进度点取消, 再续算
        let mut resumed_from_journal = 0;
        for (i, frac) in [0.35f64, 0.6, 0.85].iter().enumerate() {
            let n = ((total as f64) * frac) as usize;
            let ck = root.join(format!("ck_{}", i));
            match run(&paths, &root, Some(&ck), Some(n)) {
                Outcome::Cancelled { journal_existed } => {
                    if journal_existed {
                        resumed_from_journal += 1;
                    }
                }
                Outcome::Done { .. } => panic!("第 {} 次回调处应被取消", n),
            }
            match run(&paths, &root, Some(&ck), None) {
                Outcome::Done { img, .. } => assert!(img == baseline, "在第 {}/{} 次回调取消后续算, 结果与不中断运行不一致", n, total),
                _ => unreachable!(),
            }
        }
        assert!(resumed_from_journal >= 1, "没有任何取消点落在已有检查点之后, 续算路径未被覆盖");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod v37_sigma_clip_safety_tests {
    use super::*;

    #[test]
    fn sigma_clip_skips_non_finite_samples_without_poisoning_accumulator() {
        let mean = [0.25f32];
        let sigma = [0.02f32];
        let mut sr = [0.0f32]; let mut sg = [0.0f32]; let mut sb = [0.0f32];
        let mut sw = [0.0f32]; let mut count = [0u16];
        clip_sample(&mean, &mean, &mean, &sigma, &mut sr, &mut sg, &mut sb, &mut sw, &mut count, 0, 1.0, f32::NAN, 0.25, 0.25, 2.5, true);
        assert_eq!(sw[0], 0.0); assert_eq!(count[0], 0);
        clip_sample(&mean, &mean, &mean, &sigma, &mut sr, &mut sg, &mut sb, &mut sw, &mut count, 0, f32::INFINITY, 0.25, 0.25, 0.25, 2.5, true);
        assert_eq!(sw[0], 0.0); assert_eq!(count[0], 0);
    }

    #[test]
    fn chroma_guard_off_keeps_pure_red_that_guard_on_rejects() {
        // 纯红增量 0.09: 亮度增量 0.027 < 2.5*0.02 过亮度门,
        // 单通道 0.09 > 2.5*1.35*0.02=0.0675, 仅色度门能拒。
        let mean = [0.25f32]; let sigma = [0.02f32];
        for (guard, kept) in [(true, false), (false, true)] {
            let (mut sr, mut sg, mut sb, mut sw, mut cnt) =
                ([0f32], [0f32], [0f32], [0f32], [0u16]);
            assert_eq!(clip_sample(&mean, &mean, &mean, &sigma,
                &mut sr, &mut sg, &mut sb, &mut sw, &mut cnt,
                0, 1.0, 0.34, 0.25, 0.25, 2.5, guard), kept, "legacy guard={guard}");
            let cen = [vec![0.25f32], vec![0.25], vec![0.25]];
            let sig = [vec![0.02f32], vec![0.02], vec![0.02], vec![0.02]];
            let (mut sr, mut sg, mut sb, mut sw, mut cnt) =
                ([0f32], [0f32], [0f32], [0f32], [0u16]);
            assert_eq!(clip_sample_winsor(&cen, &sig,
                &mut sr, &mut sg, &mut sb, &mut sw, &mut cnt,
                0, 1.0, 0.34, 0.25, 0.25, 2.5, guard), kept, "winsor guard={guard}");
        }
    }

    #[test]
    fn sigma_clip_keeps_finite_inlier_and_rejects_outlier() {
        let mean = [0.25f32];
        let sigma = [0.02f32];
        let mut sr = [0.0f32]; let mut sg = [0.0f32]; let mut sb = [0.0f32];
        let mut sw = [0.0f32]; let mut count = [0u16];
        clip_sample(&mean, &mean, &mean, &sigma, &mut sr, &mut sg, &mut sb, &mut sw, &mut count, 0, 1.0, 0.26, 0.26, 0.26, 2.5, true);
        assert_eq!(count[0], 1); assert_eq!(sw[0], 1.0);
        clip_sample(&mean, &mean, &mean, &sigma, &mut sr, &mut sg, &mut sb, &mut sw, &mut count, 0, 1.0, 0.95, 0.95, 0.95, 2.5, true);
        assert_eq!(count[0], 1); assert_eq!(sw[0], 1.0);
        assert!(sr[0].is_finite() && sg[0].is_finite() && sb[0].is_finite());
    }
}


#[cfg(test)]
mod meteor_mode_tests {
    use super::*;

    #[test]
    fn dedicated_meteor_mode_forces_fusion_without_mutating_preferences() {
        let mut options = LinOptions::default();
        options.mode = MODE_METEOR;
        options.meteor = false;

        let resolved = meteor_mode_options(&options);

        assert!(resolved.meteor);
        assert!(!options.meteor);
        assert_eq!(resolved.mode, MODE_METEOR);
    }

    #[test]
    fn photography_engine_mode_ids_are_stable_and_distinct() {
        assert_eq!(MODE_LANDSCAPE, 0);
        assert_eq!(MODE_SKY, 1);
        assert_eq!(MODE_TRAILS, 2);
        assert_eq!(MODE_METEOR, 3);
    }
}


#[cfg(test)]
mod unsupported_mode_guard_tests {
    use super::*;

    struct EmptySource;
    impl LinearSource for EmptySource {
        fn count(&self) -> i32 { 0 }
        fn width(&self) -> i32 { 1 }
        fn height(&self) -> i32 { 1 }
        fn is_raw(&self, _index: i32) -> bool { false }
        fn begin_frame(&mut self, _index: i32) -> LRes<()> { Ok(()) }
        fn begin_band_frame(&mut self, _index: i32, _y0: i32, _y1: i32) -> LRes<()> { Ok(()) }
        fn read_band(&mut self, _y0: i32, _y1: i32, _r: &mut [f32], _g: &mut [f32], _b: &mut [f32]) -> LRes<()> { Ok(()) }
        fn end_frame(&mut self) {}
    }

    #[test]
    fn unknown_mode_is_rejected_before_source_validation() {
        let mut source = EmptySource;
        let mut options = LinOptions::default();
        options.mode = 99;
        let mut progress = |_done: i32, _total: i32, _text: &str| {};
        match stack(&mut source, &options, &mut progress) {
            Err(message) => assert!(message.contains("不支持的摄影模式编号")),
            Ok(_) => panic!("unknown photography mode must not fall back to landscape"),
        }
    }
}


#[cfg(test)]
mod laccum_checkpoint_bridge_tests {
    use super::*;
    use crate::linear_checkpoint::{plane_slot, StackPhase};
    use crate::linear_checkpoint_bundle::{journal_path_in, load_generation};
    use crate::store::{F32, U16, U8};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("sf-laccum-bridge-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn finalize_pass_a_clears_released_sum_handles_and_keeps_mean_planes_live() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "finalize-lifecycle", 2, 2).unwrap();
        let sum_r = store.alloc_zeroed(F32).unwrap();
        let sum_g = store.alloc_zeroed(F32).unwrap();
        let sum_b = store.alloc_zeroed(F32).unwrap();
        let sum_w = store.alloc_zeroed(F32).unwrap();
        store.write_band_f(sum_r, 0, &[2.0, 4.0, 6.0, 8.0], 2).unwrap();
        store.write_band_f(sum_g, 0, &[4.0, 8.0, 12.0, 16.0], 2).unwrap();
        store.write_band_f(sum_b, 0, &[6.0, 12.0, 18.0, 24.0], 2).unwrap();
        store.write_band_f(sum_w, 0, &[2.0; 4], 2).unwrap();
        let mut acc = LAccum {
            p_sum_r: sum_r, p_sum_g: sum_g, p_sum_b: sum_b, p_sum_w: sum_w,
            p_sum_sq: -1, p_max_r: -1, p_max_g: -1, p_max_b: -1,
            p_arg: -1, p_mean_r: -1, p_mean_g: -1, p_mean_b: -1,
            p_sig: -1, p_cov: -1, p_fp_flag: -1,
            noise_sig: 0.0, valid: 2, skipped: 0, plans: vec![],
            gated: false, p_silhouette: -1, p_partial: -1, clip_applied: false, chroma_gw: 0, chroma_gh: 0,
            chroma_cell: 0.0, decode_secs: 0.0, var_shifted: false, reject_path: String::new(), reject_kept: 0, reject_rejected: 0,
        };
        finalize_pass_a(&mut store, &mut acc, 2, 2).unwrap();
        assert_eq!([acc.p_sum_r, acc.p_sum_g, acc.p_sum_b, acc.p_sum_w], [-1; 4]);
        assert!(!store.plane_is_allocated(sum_r));
        assert!(!store.plane_is_allocated(sum_g));
        assert!(!store.plane_is_allocated(sum_b));
        assert!(!store.plane_is_allocated(sum_w));
        assert!(store.plane_is_allocated(acc.p_mean_r));
        assert!(store.plane_is_allocated(acc.p_mean_g));
        assert!(store.plane_is_allocated(acc.p_mean_b));
        assert!(store.plane_is_allocated(acc.p_cov));
        let mut mean = [0.0f32; 4];
        store.read_band_f(acc.p_mean_r, 0, &mut mean, 2).unwrap();
        assert_eq!(mean, [1.0, 2.0, 3.0, 4.0]);
        drop(store);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn live_laccum_capture_and_restore_round_trip_all_plane_slots_and_metadata() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "bridge", 8, 8).unwrap();
        let mut ids = [-1i32; 16];
        for slot in 0..16 {
            let element = if slot == plane_slot::ARG { U16 } else if slot == plane_slot::COVERAGE { U8 } else { F32 };
            ids[slot] = store.alloc_zeroed(element).unwrap();
        }
        let expected_sum_r = vec![0.375f32; 64];
        store.write_band_f(ids[plane_slot::SUM_R], 0, &expected_sum_r, 8).unwrap();
        let expected_arg = vec![300u16; 64]; // >255 帧序号往返不截断
        store.write_band_h(ids[plane_slot::ARG], 0, &expected_arg, 8).unwrap();
        // 紫色修复①: 剪影因子平面须随 journal 往返 (断点恢复后不失效)。
        let expected_silhouette = vec![0.625f32; 64];
        store.write_band_f(ids[plane_slot::SILHOUETTE], 0, &expected_silhouette, 8).unwrap();
        let plans = vec![
            LPlan { index: 0, tf: None, gate_stars: vec![], chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3] },
            LPlan { index: 1, tf: None, gate_stars: vec![], chroma_corr: None, qw: 0.8, gain: 1.1, off: [0.01, 0.0, -0.01] },
        ];
        let acc = LAccum {
            p_sum_r: ids[plane_slot::SUM_R], p_sum_g: ids[plane_slot::SUM_G],
            p_sum_b: ids[plane_slot::SUM_B], p_sum_w: ids[plane_slot::SUM_W],
            p_sum_sq: ids[plane_slot::SUM_SQ], p_max_r: ids[plane_slot::MAX_R],
            p_max_g: ids[plane_slot::MAX_G], p_max_b: ids[plane_slot::MAX_B],
            p_arg: ids[plane_slot::ARG], p_mean_r: ids[plane_slot::MEAN_R],
            p_mean_g: ids[plane_slot::MEAN_G], p_mean_b: ids[plane_slot::MEAN_B],
            p_sig: ids[plane_slot::SIGMA], p_cov: ids[plane_slot::COVERAGE],
            p_fp_flag: ids[plane_slot::FIXED_PATTERN_FLAG], noise_sig: 0.0125, valid: 2, skipped: 1,
            plans, gated: true, p_silhouette: ids[plane_slot::SILHOUETTE], p_partial: -1,
            clip_applied: false, chroma_gw: 4,
            chroma_gh: 4, chroma_cell: 2.0, decode_secs: 12.0, var_shifted: false, reject_path: String::new(), reject_kept: 0, reject_rejected: 0,
        };
        let journal_path = journal_path_in(&dir);
        save_accum_generation(&dir, &journal_path, &store, &acc, StackPhase::PassA,
            8, 8, 3, "source-fingerprint", vec![false], vec![], "bridge-gen").unwrap();
        drop(store);
        let bundle = load_generation(&dir, &journal_path, "source-fingerprint").unwrap();
        let (restored_store, restored, journal) = restore_accum_from_bundle(bundle).unwrap();
        assert_eq!(restored.valid, 2);
        assert_eq!(restored.skipped, 1);
        assert_eq!(restored.noise_sig, 0.0125);
        assert!(restored.gated);
        assert_eq!(restored.chroma_gw, 4);
        assert_eq!(restored.chroma_gh, 4);
        assert_eq!(restored.chroma_cell, 2.0);
        assert_eq!(restored.plans.len(), 2);
        assert_eq!(restored.plans[1].index, 1);
        assert_eq!(restored.plans[1].qw, 0.8);
        assert_eq!(journal.phase, StackPhase::PassA);
        for slot in 0..16 {
            assert!(restored_store.plane_is_allocated(journal.plane_ids[slot]));
        }
        let mut restored_sum_r = vec![0.0f32; 64];
        restored_store.read_band_f(restored.p_sum_r, 0, &mut restored_sum_r, 8).unwrap();
        assert_eq!(restored_sum_r, expected_sum_r);
        let mut restored_arg = vec![0u16; 64];
        restored_store.read_band_h(restored.p_arg, 0, &mut restored_arg, 8).unwrap();
        assert_eq!(restored_arg, expected_arg);
        assert_eq!(restored.p_silhouette, journal.plane_ids[plane_slot::SILHOUETTE]);
        let mut restored_silhouette = vec![0.0f32; 64];
        restored_store.read_band_f(restored.p_silhouette, 0, &mut restored_silhouette, 8).unwrap();
        assert_eq!(restored_silhouette, expected_silhouette);
        assert_eq!(restored.decode_secs, 0.0);
        drop(restored_store);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn default_options_disable_checkpoint_resume() {
        let opt = LinOptions::default();
        assert!(opt.checkpoint_dir.is_none());
        assert!(opt.checkpoint_fingerprint.is_empty());
    }

    #[test]
    fn laccum_capture_rejects_inconsistent_frame_accounting() {
        let acc = LAccum {
            p_sum_r: -1, p_sum_g: -1, p_sum_b: -1, p_sum_w: -1,
            p_sum_sq: -1, p_max_r: -1, p_max_g: -1, p_max_b: -1,
            p_arg: -1, p_mean_r: -1, p_mean_g: -1, p_mean_b: -1,
            p_sig: -1, p_cov: -1, p_fp_flag: -1, noise_sig: 0.0,
            valid: 2, skipped: 0, plans: vec![], gated: false, p_silhouette: -1, p_partial: -1,
            clip_applied: false, chroma_gw: 0, chroma_gh: 0,
            chroma_cell: 0.0, decode_secs: 0.0, var_shifted: false, reject_path: String::new(), reject_kept: 0, reject_rejected: 0,
        };
        assert!(checkpoint_journal_from_accum(&acc, StackPhase::Planned,
            8, 8, 3, "fingerprint", vec![], vec![]).is_err());
    }
}

/// 耗时剖析 (手动, 不在常规测试里跑): 3072×4096 合成序列, 选项贴近真机日志。
/// 用法: cargo test --release --lib profile_full_size -- --ignored --nocapture
#[cfg(test)]
mod profile_tests {
    #[test]
    fn rescue_anchor_budget_prefers_nearest_and_is_bounded() {
        // 目标帧 60, 已对齐 1..=59, 额度 12 -> 59,58,...,48
        let all: Vec<i32> = (1..=59).collect();
        let got = super::nearest_anchor_budget(all.clone(), 60, 0, 12);
        assert_eq!(got, (48..=59).rev().collect::<Vec<i32>>());
        // 已试 5 个 -> 只剩 7 个额度
        assert_eq!(super::nearest_anchor_budget(all.clone(), 60, 5, 12).len(), 7);
        // 额度用完 -> 空
        assert!(super::nearest_anchor_budget(all.clone(), 60, 12, 12).is_empty());
        assert!(super::nearest_anchor_budget(all, 60, 99, 12).is_empty());
        // 前后都有锚点时按距离交替, 距离相同取序号小的
        assert_eq!(super::nearest_anchor_budget(vec![1, 5, 6, 9], 7, 0, 3), vec![6, 5, 9]);
    }

    use super::dng_cache_tests::make_dng_px;
    use super::*;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as f64) / ((1u64 << 31) as f64)
        }
    }

    #[test]
    fn meteor_trails_only_keeps_streak_and_fills_display_planes() {
        const W: u32 = 3072;
        const H: u32 = 4096;
        const NF: usize = 6;
        let root = std::env::temp_dir().join(format!("starstack-trails-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut r = Lcg(7);
        let stars: Vec<(f64, f64, f64)> = (0..900)
            .map(|_| (60.0 + r.next() * (W as f64 - 140.0), 60.0 + r.next() * (H as f64 - 140.0), 4000.0 + r.next() * 26000.0))
            .collect();
        let mut paths = Vec::new();
        for k in 0..NF {
            let (dx, dy) = (k as f64 * 2.3, -(k as f64) * 1.6);
            let mut noise = Lcg(100 + k as u64);
            let mut px: Vec<u16> = (0..(W * H) as usize)
                .map(|i| {
                    let y = (i / W as usize) as f64 / H as f64;
                    (1000.0 + 300.0 * y + (noise.next() + noise.next() + noise.next() - 1.5) * 60.0) as u16
                })
                .collect();
            for &(sx, sy, amp) in &stars {
                let (cx, cy) = (sx + dx, sy + dy);
                for y in (cy as i32 - 8)..=(cy as i32 + 8) {
                    for x in (cx as i32 - 8)..=(cx as i32 + 8) {
                        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
                            continue;
                        }
                        let d2 = (x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2);
                        let v = amp * (-d2 / (2.0 * 2.0 * 2.0)).exp();
                        let p = &mut px[(y as u32 * W + x as u32) as usize];
                        *p = (*p as f64 + v).min(65000.0) as u16;
                    }
                }
            }
            // 第 2 帧: 一条约 220 px 的流星
            if k == 2 {
                for t in 0..220u32 {
                    for y in 0..3u32 {
                        px[((300 + t / 3 + y) * W + 200 + t) as usize] = 30000;
                    }
                }
            }
            let p = root.join(format!("f{}.dng", k));
            std::fs::write(&p, make_dng_px(W, H, &px)).unwrap();
            paths.push(p);
        }
                let mut opt = LinOptions::default();
        opt.mode = MODE_METEOR;
        opt.hot_filter = false;
        opt.temp_dir = root.clone();
        opt.selfcheck = false;
        opt.meteor = true;
        opt.export_float = true;
        opt.purity = true;
        opt.enhance_mode = 2;
        opt.mw_enhance = 2;
        opt.sky_flatten = true;
        opt.chroma_nr = 3;
        opt.quality_reject = true;
        opt.quality_weight = true;
        let run = |trails: bool| {
            let mut o = opt.clone();
            o.meteor_trails_only = trails;
            let mut src = DngSource::new(paths.clone(), false).unwrap();
            let mut prog = |_d: i32, _t: i32, _s: &str| {};
            stack(&mut src, &o, &mut prog).expect("堆栈应成功")
        };
        let (full, only) = (run(false), run(true));
        eprintln!("METEOR full={} trails={}\n{}", full.meteor_changed, only.meteor_changed, only.line_diag);
        assert!(only.meteor_changed > 200, "流星应保留: {}", only.meteor_changed);
        assert!(only.meteor_changed <= full.meteor_changed);
        assert!(only.disp16_planes.iter().all(|&p| p >= 0));
        let mut only = only;
        let st = only.store.as_mut().unwrap();
        let mut row = vec![0u16; (W * H) as usize];
        st.read_band_h(only.lin16_planes[1], 0, &mut row, H as i32).unwrap();
        // 流星帧是第 2 帧, 参考帧坐标 = 帧坐标 - 第 2 帧位移
        let (mx, my) = (200 + 110 - 5, 300 + 36 + 1 + 3);
        let peak = (-10i32..=10).map(|d| row[((my + d) as u32 * W + mx as u32) as usize]).max().unwrap();
        let bg = row[((my + 40) as u32 * W + mx as u32) as usize];
        assert!(peak as u32 > bg as u32 * 4, "流星位置 {} 背景 {}", peak, bg);
        let med = |v: &[u16]| { let mut s: Vec<u16> = v.iter().step_by(101).copied().collect(); s.sort_unstable(); s[s.len() / 2] };
        let lin_med = med(&row);
        st.read_band_h(only.disp16_planes[1], 0, &mut row, H as i32).unwrap();
        let disp_med = med(&row);
        eprintln!("METEOR 中位值 线性={} 成品={}", lin_med, disp_med);
        assert!(disp_med > lin_med);
    }

    #[test]
    #[ignore]
    fn profile_full_size() {
        const W: u32 = 3072;
        const H: u32 = 4096;
        const NF: usize = 6;
        let root = std::env::temp_dir().join(format!("starstack-prof-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut r = Lcg(7);
        let stars: Vec<(f64, f64, f64)> = (0..900)
            .map(|_| (60.0 + r.next() * (W as f64 - 140.0), 60.0 + r.next() * (H as f64 - 140.0), 4000.0 + r.next() * 26000.0))
            .collect();
        let mut paths = Vec::new();
        for k in 0..NF {
            let (dx, dy) = (k as f64 * 2.3, -(k as f64) * 1.6);
            let mut noise = Lcg(100 + k as u64);
            let mut px: Vec<u16> = (0..(W * H) as usize)
                .map(|i| {
                    let y = (i / W as usize) as f64 / H as f64;
                    (1000.0 + 300.0 * y + (noise.next() + noise.next() + noise.next() - 1.5) * 60.0) as u16
                })
                .collect();
            for &(sx, sy, amp) in &stars {
                let (cx, cy) = (sx + dx, sy + dy);
                for y in (cy as i32 - 8)..=(cy as i32 + 8) {
                    for x in (cx as i32 - 8)..=(cx as i32 + 8) {
                        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
                            continue;
                        }
                        let d2 = (x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2);
                        let v = amp * (-d2 / (2.0 * 2.0 * 2.0)).exp();
                        let p = &mut px[(y as u32 * W + x as u32) as usize];
                        *p = (*p as f64 + v).min(65000.0) as u16;
                    }
                }
            }
            let p = root.join(format!("f{}.dng", k));
            std::fs::write(&p, make_dng_px(W, H, &px)).unwrap();
            paths.push(p);
        }
        let mut src = DngSource::new(paths, true).unwrap();
        let mut opt = LinOptions::default();
        opt.mode = MODE_METEOR;
        opt.temp_dir = root.clone();
        opt.selfcheck = false;
        opt.meteor = true;
        opt.purity = true;
        opt.enhance_mode = 2;
        opt.mw_enhance = 2;
        opt.sky_flatten = true;
        opt.chroma_nr = 3;
        opt.quality_reject = true;
        opt.quality_weight = true;
        let mut prog = |_d: i32, _t: i32, _s: &str| {};
        let t = std::time::Instant::now();
        let res = stack(&mut src, &opt, &mut prog).expect("堆栈应成功");
        eprintln!(
            "PROFILE wall={:.1}s decode={:.1} detect={:.1} align={:.1} accum={:.1} post={:.1} (mw={:.1} chroma={:.1} recon={:.1} purity={:.1} flat={:.1} spike={:.1} tone={:.1}) export={:.1} total={:.1}",
            t.elapsed().as_secs_f64(), res.phase_decode, res.phase_detect, res.phase_align, res.phase_accum,
            res.phase_post, res.phase_mw, res.phase_chroma, res.phase_recon, res.phase_purity, res.phase_flat,
            res.phase_spike, res.phase_tone, res.phase_export, res.phase_total
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}


#[test]
fn checkpoint_space_decision_three_tiers() {
    // NEF 6064x4040 x10: 缓存门槛 2218 MiB, 检查点另需 2523 MiB (108 B/px, 含剪影因子平面)
    let reserved = crate::job::cache_need_bytes(6064, 4040, 10);
    assert_eq!(reserved >> 20, 2218);
    // 充足: 两者都开
    let (on, line, why) = checkpoint_space_decision(6064, 4040, reserved, 5000 << 20);
    assert!(on && why.is_empty() && line.contains("检查点: 已启用"), "{}", line);
    // 中等: 缓存够、检查点不够 -> 关检查点并注明
    let (on, line, why) = checkpoint_space_decision(6064, 4040, reserved, 3000 << 20);
    assert!(!on && why.contains("检查点因空间不足已关闭"), "{}", why);
    assert!(line.contains("优先保留解码缓存"), "{}", line);
    // 极小: 同样关检查点 (缓存回退由 job 层判定)
    let (on, _, why) = checkpoint_space_decision(6064, 4040, reserved, 900 << 20);
    assert!(!on && why.contains("另需约 2523 MB"), "{}", why);
    // statvfs 失败 (free<=0): 不关, 维持旧行为
    let (on, _, _) = checkpoint_space_decision(6064, 4040, reserved, 0);
    assert!(on);
    // 无缓存帧组基线: 64 B/px + 256 MiB
    let (on, _, _) = checkpoint_space_decision(3000, 2000, 0, 2000 << 20);
    assert!(on);
    let (on, _, _) = checkpoint_space_decision(3000, 2000, 0, 1000 << 20);
    assert!(!on);
}

#[test]
fn source_range_wholly_out_of_frame_stays_inside_begin_region() {
    // M31 30 张无跟踪 CR2 回归: 纵向位移约 +647px 时 chunk
    // 2560..3072 的 begin 区域为 3183..3464 (区域含 3182..3464),
    // 子带 2944..3072 的源行整体在帧外。旧回退返回输出带 ±8
    // (2936..3080), read_band 落在区域外 246 行 -> 去马赛克负
    // 索引 panic。修复后应贴帧下边缘, 且被 begin 区域包含。
    use super::accum::{expand_min_rows, source_range};
    let (w, h) = (5202, 3464);
    let tf = Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, 647.0]]);
    let (sy0, sy1) = source_range(&tf, w, h, 2560, 3072);
    let (by0, by1) = expand_min_rows((sy0 - 16).max(0), (sy1 + 16).min(h), h);
    assert_eq!((by0, by1), (3183, 3464));
    assert_eq!(source_range(&tf, w, h, 2944, 3072), (h - 1, h));
    // 反方向大位移: 贴上边缘
    let tf_up = Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, -647.0]]);
    assert_eq!(source_range(&tf_up, w, h, 0, 128), (0, 1));
    // 不变量扫掠: 任意纵向位移下, pass A 每个 chunk 的每个
    // 128 行子带 read 范围都落在 chunk begin 区域内 (含 1px 边缘
    // 容差: 区域实际含 by0-1..by1+1 钳制后范围)。
    for shift in (-1200..=1200).step_by(37) {
        let tf = Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, shift as f64]]);
        let mut cy0 = 0;
        while cy0 < h {
            let cy1 = (cy0 + 512).min(h);
            let (sy0, sy1) = source_range(&tf, w, h, cy0, cy1);
            let (by0, by1) = expand_min_rows((sy0 - 16).max(0), (sy1 + 16).min(h), h);
            let (ry0, ry1) = ((by0 - 1).max(0), (by1 + 1).min(h));
            let mut y0 = cy0;
            while y0 < cy1 {
                let y1 = (y0 + 128).min(cy1);
                let (a, b) = source_range(&tf, w, h, y0, y1);
                assert!(
                    a >= ry0 && b <= ry1 && a < b,
                    "shift={} chunk={}..{} sub={}..{} read={}..{} region={}..{}",
                    shift, cy0, cy1, y0, y1, a, b, ry0, ry1
                );
                y0 = y1;
            }
            cy0 = cy1;
        }
    }
}


#[cfg(test)]
mod invalid_sample_accumulation_tests {
    use super::stage_sample;

    #[test]
    fn stage_sample_skips_nan_and_infinite_rgb_without_poisoning_accumulators() {
        let mut r = [0.0f32; 1];
        let mut g = [0.0f32; 1];
        let mut b = [0.0f32; 1];
        let mut w = [0.0f32; 1];
        let mut sq = [0.0f32; 1];
        stage_sample(&mut r, &mut g, &mut b, &mut w, Some(&mut sq), None, 0, 1.0, f32::NAN, 2.0, 3.0);
        stage_sample(&mut r, &mut g, &mut b, &mut w, Some(&mut sq), None, 0, 1.0, 1.0, f32::INFINITY, 3.0);
        stage_sample(&mut r, &mut g, &mut b, &mut w, Some(&mut sq), None, 0, f32::NAN, 1.0, 2.0, 3.0);
        assert_eq!((r[0], g[0], b[0], w[0], sq[0]), (0.0, 0.0, 0.0, 0.0, 0.0));
        stage_sample(&mut r, &mut g, &mut b, &mut w, Some(&mut sq), None, 0, 1.0, 2.0, 3.0, 4.0);
        assert_eq!((r[0], g[0], b[0], w[0]), (2.0, 3.0, 4.0, 1.0));
        assert!(sq[0].is_finite());
    }
}


#[cfg(test)]
mod invalid_proxy_sample_tests {
    use super::ProxyBuilder;

    #[test]
    fn proxy_builder_skips_nonfinite_samples_without_nan_contamination() {
        let mut proxy = ProxyBuilder::new(8, 8, true);
        let r = vec![1.0f32; 64];
        let g = vec![1.0f32; 64];
        let b = vec![1.0f32; 64];
        proxy.add_band(&r, &g, &b, 0, 8);
        let bad = vec![f32::NAN; 64];
        proxy.add_band(&bad, &g, &b, 0, 8);
        let out = proxy.finish();
        assert!(out.gray.iter().all(|v| v.is_finite()));
        assert!(out.cells.iter().flatten().all(|v| v.is_finite()));
        assert!(out.linear_gray.unwrap().iter().all(|v| v.is_finite()));
    }

    #[test]
    fn proxy_builder_respects_explicit_validity_mask_for_finite_pixels() {
        let mut proxy = ProxyBuilder::new(8, 8, true);
        let r = vec![2.0f32; 64];
        let g = vec![2.0f32; 64];
        let b = vec![2.0f32; 64];
        let mut valid = vec![1u8; 64];
        valid[0] = 0;
        proxy.add_band_masked(&r, &g, &b, Some(&valid), 0, 8);
        let out = proxy.finish();
        assert!(out.gray.iter().all(|v| v.is_finite()));
        assert!(out.cells.iter().flatten().all(|v| v.is_finite()));
    }
}

/// 第二梯队 6/7: 混合帧组归一 + EXIF 方向全链 (引擎侧)。
#[cfg(test)]
mod tier2_mixed_orientation_tests {
    use super::dng_cache_tests::make_dng_px_ori;
    use super::*;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sf-tier2-{}-{}-{}", tag, std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_argb(path: &std::path::Path, px: &[(u8, u8, u8)]) {
        let mut bytes = Vec::new();
        for &(r, g, b) in px {
            bytes.extend_from_slice(&[b, g, r, 255]);
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn mixed_argb_rescale_to_canvas() {
        let dir = tmpdir("rescale");
        // 2x2 原生 -> 4x4 画布双线性放大, 角点保持原值 (sRGB 线性化后)
        let f = dir.join("a.argb");
        write_argb(&f, &[(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)]);
        let mut src = MixedSource::new(
            vec![FrameKind::Argb(f, Some((2, 2)), 1)], false).unwrap();
        src.set_canvas(4, 4).unwrap();
        src.begin_frame(0).unwrap();
        let (mut r, mut g, mut b) = (vec![0f32; 16], vec![0f32; 16], vec![0f32; 16]);
        src.read_band(0, 4, &mut r, &mut g, &mut b).unwrap();
        assert!(r[0] > 0.99 && g[0] < 0.01, "左上应为红: {} {}", r[0], g[0]);
        assert!(g[3] > 0.99 && r[3] < 0.01, "右上应为绿");
        assert!(b[12] > 0.99 && r[12] < 0.01, "左下应为蓝");
        assert!(r[15] > 0.99 && g[15] > 0.99 && b[15] > 0.99, "右下应为白");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mixed_transposed_frame_rotates_by_exif_difference() {
        let dir = tmpdir("rotate");
        // 画布帧: 4x2 横向 ori=1; 转置帧: 2x4 竖向 ori=8 (显示旋转 270°),
        // 修正 = 顺时针 90°。竖帧左上红点顺时针旋转后应到画布右上。
        let f0 = dir.join("a.argb");
        write_argb(&f0, &[(10, 10, 10); 8]);
        let f1 = dir.join("b.argb");
        let mut px = vec![(10u8, 10u8, 10u8); 8];
        px[0] = (255, 0, 0); // 竖帧 (0,0)
        write_argb(&f1, &px);
        let mut src = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((4, 2)), 1),
            FrameKind::Argb(f1, Some((2, 4)), 8),
        ], false).unwrap();
        src.set_canvas(4, 2).unwrap();
        assert!(src.normalized_frames().iter().any(|s| s.contains("顺时针")));
        src.begin_frame(1).unwrap();
        let (mut r, mut g, mut b) = (vec![0f32; 8], vec![0f32; 8], vec![0f32; 8]);
        src.read_band(0, 2, &mut r, &mut g, &mut b).unwrap();
        let argmax = r.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(argmax, 3, "红点应旋到画布右上 (3,0), 实际索引 {argmax}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mixed_quality_gates_reject_aspect_and_extreme_scale() {
        let dir = tmpdir("gates");
        let f = dir.join("a.argb");
        write_argb(&f, &[(0, 0, 0); 16]);
        // 宽高比不一致 (4x4 -> 8x4)
        let mut src = MixedSource::new(
            vec![FrameKind::Argb(f.clone(), Some((4, 4)), 1)], false).unwrap();
        let e = src.set_canvas(8, 4).unwrap_err();
        assert!(e.contains("宽高比"), "{e}");
        // 缩放超限 (4x4 -> 64x64 = 16x)
        let e = src.set_canvas(64, 64).unwrap_err();
        assert!(e.contains("相差过大"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dng_orientation_band_matches_full_decode_all_values() {
        // 存储 16x12 RGGB 渐变; 对每个 EXIF Orientation 值, 分带读取
        // (begin_band_frame 区域路径) 必须与整帧 decode_linear 显示方向一致。
        let (w, h) = (16u32, 12u32);
        let px: Vec<u16> = (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            (2000 + x * 900 + y * 1700) as u16
        }).collect();
        for ori in [1u16, 2, 3, 4, 5, 6, 7, 8] {
            let dir = tmpdir(&format!("ori{ori}"));
            let f = dir.join("f.dng");
            std::fs::write(&f, make_dng_px_ori(w, h, &px, ori)).unwrap();
            let data = std::fs::read(&f).unwrap();
            let probe = crate::dng::probe(&data);
            assert!(probe.supported, "ori={ori} 探测失败: {:?}", probe.reason);
            assert_eq!(probe.orientation, ori as i32);
            let (dw, dh) = (probe.display_width, probe.display_height);
            if ori >= 5 {
                assert_eq!((dw, dh), (h as i32, w as i32), "ori={ori} 显示尺寸应转置");
            } else {
                assert_eq!((dw, dh), (w as i32, h as i32));
            }
            let full = crate::dng::decode_linear(&data, &probe).unwrap();
            let mut src = DngSource::new(vec![f], false).unwrap();
            // 分两带读 (区域解码路径)
            let mut got = [vec![0f32; (dw * dh) as usize],
                           vec![0f32; (dw * dh) as usize],
                           vec![0f32; (dw * dh) as usize]];
            let mid = dh / 2;
            for (y0, y1) in [(0, mid), (mid, dh)] {
                src.begin_band_frame(0, y0, y1).unwrap();
                let cnt = ((y1 - y0) * dw) as usize;
                let off = (y0 * dw) as usize;
                let (r, rest) = got.split_at_mut(1);
                let (g, b) = rest.split_at_mut(1);
                src.read_band(y0, y1, &mut r[0][off..off + cnt],
                    &mut g[0][off..off + cnt], &mut b[0][off..off + cnt]).unwrap();
                src.end_frame();
            }
            for i in 0..(dw * dh) as usize {
                for c in 0..3 {
                    let want = full.rgb[i * 3 + c];
                    assert!((got[c][i] - want).abs() < 1e-6,
                        "ori={ori} 像素 {i} 通道 {c}: band={} full={want}", got[c][i]);
                }
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn cross_format_align_cap_only_for_mixed_disparate_counts() {
        // Farm 型: RAW 180 vs 机内 JPG 2207 -> 截到 180
        assert_eq!(
            cross_format_align_cap(&[true, true, false, false], &[180, 175, 2207, 2100]),
            Some(175));
        // 纯格式组不截 (回归逐字节不变)
        assert_eq!(cross_format_align_cap(&[true, true], &[180, 2207]), None);
        assert_eq!(cross_format_align_cap(&[false, false], &[180, 2207]), None);
        // 混合但星数接近不截 (frames66 型)
        assert_eq!(
            cross_format_align_cap(&[true, false], &[1010, 1314]), None);
        // 最小星数太少不截
        assert_eq!(
            cross_format_align_cap(&[true, false], &[10, 900]), None);
    }

    #[test]
    fn radial_distortion_difference_aligns_via_seed() {
        // 跨格式几何口径差: 目标星表 = 参考星表经径向扩张
        // (k1=0.05, 边缘位移约 90px@3000x2000) + 平移 (6,-4)。
        // 三角形边长比系统性偏移, 应由径向种子兜底对齐成功。
        let (w, h) = (3000i32, 2000i32);
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = cx.hypot(cy);
        let mut seed = 12345u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 33) as f64) / (1u64 << 31) as f64
        };
        let mut ref_stars = Vec::new();
        let mut tgt_stars = Vec::new();
        for i in 0..220 {
            let x = 80.0 + rnd() * (w as f64 - 160.0);
            let y = 60.0 + rnd() * (h as f64 * 0.72);
            let v = 1000.0 - i as f32;
            ref_stars.push(crate::detector::Star {
                x: x as f32, y: y as f32, value: v, peak: v, area: 9,
            });
            let (u, vv) = ((x - cx) / r, (y - cy) / r);
            let s = 1.0 + 0.05 * (u * u + vv * vv);
            tgt_stars.push(crate::detector::Star {
                x: (cx + (x - cx) * s + 6.0) as f32,
                y: (cy + (y - cy) * s - 4.0) as f32,
                value: v, peak: v, area: 25,
            });
        }
        let tf = crate::aligner::align_refined(&ref_stars, &tgt_stars, w, h, false)
            .expect("径向畸变差星表应对齐成功");
        assert!(tf.val_frac2 >= 0.45, "frac2={}", tf.val_frac2);
        assert!(tf.median_residual <= 2.0, "resid={}", tf.median_residual);
    }

    #[test]
    fn mixed_transposed_ori6_canvas_rotates_clockwise() {
        // 竖拍全链: 画布竖向 2x4 ori=6 参考帧 (显示 = 存储顺时针 90°);
        // 横向帧 4x2 ori=1 (显示 = 存储) 同传感器方向时, 归一到竖画布
        // 应顺时针 90° (EXIF 差 90-0=90)。横帧左上红点顺时针旋转后
        // 应到竖画布右上 (索引 1)。
        let dir = tmpdir("rotate6");
        let f0 = dir.join("a.argb");
        write_argb(&f0, &[(10, 10, 10); 8]);
        let f1 = dir.join("b.argb");
        let mut px = vec![(10u8, 10u8, 10u8); 8];
        px[0] = (255, 0, 0);
        write_argb(&f1, &px);
        let mut src = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((2, 4)), 6),
            FrameKind::Argb(f1, Some((4, 2)), 1),
        ], false).unwrap();
        src.set_canvas(2, 4).unwrap();
        assert!(src.normalized_frames().iter().any(|s| s.contains("顺时针")),
            "{:?}", src.normalized_frames());
        src.begin_frame(1).unwrap();
        let (mut r, mut g, mut b) = (vec![0f32; 8], vec![0f32; 8], vec![0f32; 8]);
        src.read_band(0, 4, &mut r, &mut g, &mut b).unwrap();
        let argmax = r.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(argmax, 1, "红点应顺时针旋到竖画布右上 (1,0), 实际索引 {argmax}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rotation_correction_deg_table_and_mirror_reject() {
        // 画布 ori=8 (270°) 为参考: 横幅 ori=1 需顺时针 270°,
        // ori=6 (90°) 需 180°, 同方向 0°。
        assert_eq!(rotation_correction_deg(1, 8).unwrap(), Some(270));
        assert_eq!(rotation_correction_deg(6, 8).unwrap(), Some(180));
        assert_eq!(rotation_correction_deg(8, 8).unwrap(), Some(0));
        assert_eq!(rotation_correction_deg(3, 1).unwrap(), Some(180));
        assert_eq!(rotation_correction_deg(8, 1).unwrap(), Some(90));
        // 镜像性相同 (5 vs 7) 相对变换仍是旋转; 不同则明确报错。
        assert_eq!(rotation_correction_deg(5, 7).unwrap(), Some(180));
        let e = rotation_correction_deg(2, 1).unwrap_err();
        assert!(e.contains("镜像"), "{e}");
        // 方向未知不判定, 交尺寸推断。
        assert_eq!(rotation_correction_deg(0, 1).unwrap(), None);
        assert_eq!(rotation_correction_deg(1, 0).unwrap(), None);
    }

    #[test]
    fn majority_dims_prefers_count_then_pixels_then_earliest() {
        // 首帧横幅、其余竖幅: 画布竖幅。
        assert_eq!(majority_dims(&[(6742, 4498), (4498, 6742), (4498, 6742)]),
            Some((4498, 6742)));
        // 并列取像素数大者; 再并列取最早。
        assert_eq!(majority_dims(&[(100, 50), (200, 100)]), Some((200, 100)));
        assert_eq!(majority_dims(&[(100, 50), (50, 100)]), Some((100, 50)));
        assert_eq!(majority_dims(&[]), None);
    }

    #[test]
    fn majority_canvas_rotates_only_minority_frame_exactly() {
        let dir = tmpdir("majority");
        // 首帧横向 4x2 ori=1, 其余竖向 2x4 ori=8: 缺省画布应为
        // 竖向, 首帧顺时针 270° 精确旋转 (红点 (0,0) -> 左下)。
        let f0 = dir.join("a.argb");
        let mut px = vec![(10u8, 10, 10); 8];
        px[0] = (255, 0, 0);
        write_argb(&f0, &px);
        let f1 = dir.join("b.argb");
        write_argb(&f1, &[(10, 10, 10); 8]);
        let f2 = dir.join("c.argb");
        write_argb(&f2, &[(10, 10, 10); 8]);
        let mut src = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((4, 2)), 1),
            FrameKind::Argb(f1, Some((2, 4)), 8),
            FrameKind::Argb(f2, Some((2, 4)), 8),
        ], false).unwrap();
        assert_eq!((src.w, src.h), (2, 4), "画布应取多数竖幅");
        assert_eq!(src.canvas_orientation(), 8);
        assert_eq!(src.frame_rotations(), vec![270, 0, 0]);
        src.begin_frame(0).unwrap();
        let (mut r, mut g, mut b) = (vec![0f32; 8], vec![0f32; 8], vec![0f32; 8]);
        src.read_band(0, 4, &mut r, &mut g, &mut b).unwrap();
        let argmax = r.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(argmax, 6, "红点应旋到竖画布左下 (0,3), 实际索引 {argmax}");
        // 精确旋转: 红点值与直通帧同口径 (sRGB 线性化 1.0), 无插值衰减。
        assert!(r[6] > 0.99, "精确旋转不应衰减: {}", r[6]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn same_dims_180_frame_rotates_exactly() {
        let dir = tmpdir("rot180");
        // 同尺寸倒置帧 ori=3 vs 画布 ori=1: 旋转 180°, 红点
        // (0,0) -> 右下 (3,1)。旧实现同尺寸直通不旋转。
        let f0 = dir.join("a.argb");
        write_argb(&f0, &[(10, 10, 10); 8]);
        let f1 = dir.join("b.argb");
        let mut px = vec![(10u8, 10, 10); 8];
        px[0] = (255, 0, 0);
        write_argb(&f1, &px);
        let f2 = dir.join("c.argb");
        write_argb(&f2, &[(10, 10, 10); 8]);
        let mut src = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((4, 2)), 1),
            FrameKind::Argb(f1, Some((4, 2)), 3),
            FrameKind::Argb(f2, Some((4, 2)), 1),
        ], false).unwrap();
        assert_eq!(src.frame_rotations(), vec![0, 180, 0]);
        src.begin_frame(1).unwrap();
        let (mut r, mut g, mut b) = (vec![0f32; 8], vec![0f32; 8], vec![0f32; 8]);
        src.read_band(0, 2, &mut r, &mut g, &mut b).unwrap();
        let argmax = r.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(argmax, 7, "红点应旋到右下 (3,1), 实际索引 {argmax}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mirrored_frame_against_plain_canvas_errors_explicitly() {
        let dir = tmpdir("mirror");
        let f0 = dir.join("a.argb");
        write_argb(&f0, &[(10, 10, 10); 8]);
        let f1 = dir.join("b.argb");
        write_argb(&f1, &[(10, 10, 10); 8]);
        let f2 = dir.join("c.argb");
        write_argb(&f2, &[(10, 10, 10); 8]);
        let e = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((4, 2)), 1),
            FrameKind::Argb(f1, Some((4, 2)), 2),
            FrameKind::Argb(f2, Some((4, 2)), 1),
        ], false).err().expect("镜像帧应明确报错");
        assert!(e.contains("镜像"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_orientation_transposed_assumes_cw90_and_notes_it() {
        let dir = tmpdir("assumed");
        let f0 = dir.join("a.argb");
        write_argb(&f0, &[(10, 10, 10); 8]);
        let f1 = dir.join("b.argb");
        write_argb(&f1, &[(10, 10, 10); 8]);
        let src = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((4, 2)), 0),
            FrameKind::Argb(f1, Some((2, 4)), 0),
        ], false).unwrap();
        assert_eq!(src.frame_rotations(), vec![0, 90]);
        assert!(src.normalized_frames().iter().any(|s| s.contains("假定")),
            "{:?}", src.normalized_frames());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn scaled_plane_cache_shared_across_forks() {
        // 旋转帧平面缓存跨 fork 共享: 首解后删源文件, fork 仍能
        // begin+read 同帧 (命中缓存), 不逐带重解码。
        let dir = tmpdir("cache");
        let f0 = dir.join("a.argb");
        write_argb(&f0, &[(10, 10, 10); 8]);
        let f1 = dir.join("b.argb");
        let mut px = vec![(10u8, 10, 10); 8];
        px[0] = (255, 0, 0);
        write_argb(&f1, &px);
        let f2 = dir.join("c.argb");
        write_argb(&f2, &[(10, 10, 10); 8]);
        let mut src = MixedSource::new(vec![
            FrameKind::Argb(f0, Some((4, 2)), 1),
            FrameKind::Argb(f1.clone(), Some((2, 4)), 8),
            FrameKind::Argb(f2, Some((4, 2)), 1),
        ], false).unwrap();
        src.begin_frame(1).unwrap();
        src.end_frame();
        std::fs::remove_file(&f1).unwrap();
        let mut forked = src.fork().expect("MixedSource 应支持 fork");
        forked.begin_frame(1).unwrap();
        let (mut r, mut g, mut b) = (vec![0f32; 8], vec![0f32; 8], vec![0f32; 8]);
        forked.read_band(0, 2, &mut r, &mut g, &mut b).unwrap();
        assert!(r[3] > 0.99, "缓存命中红点应在右上: {:?}", r);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dng_mixed_orientation_group_normalizes_to_majority() {
        // 纯 DNG 横竖混组 (校准帧同路径): 存储 16x12, ori=6 显示
        // 12x16 竖幅 x2 + ori=1 显示 16x12 横幅 x1 -> 画布竖幅,
        // 横幅帧旋转 90° 后尺寸与画布全等, 读取成功。
        let (w, h) = (16u32, 12u32);
        let px: Vec<u16> = (0..w * h).map(|i| 2000 + (i % 5000) as u16).collect();
        let dir = tmpdir("dngmix");
        let mut frames = Vec::new();
        for (i, ori) in [6u16, 6, 1].iter().enumerate() {
            let f = dir.join(format!("f{i}.dng"));
            std::fs::write(&f, make_dng_px_ori(w, h, &px, *ori)).unwrap();
            frames.push(FrameKind::Dng(f));
        }
        let mut src = MixedSource::new(frames, false).unwrap();
        assert_eq!((src.w, src.h), (12, 16));
        assert_eq!(src.frame_rotations(), vec![0, 0, 90]);
        src.begin_frame(2).unwrap();
        let n = 12 * 16;
        let (mut r, mut g, mut b) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        src.read_band(0, 16, &mut r, &mut g, &mut b).unwrap();
        assert!(r.iter().all(|v| v.is_finite()));
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod phase1_tests {
    use super::*;

    #[test]
    fn clip_sample_count_survives_300_frames() {
        // st_cnt u16: 300 帧全保留时计数=300 (旧 u8 回绕为 44,
        // <CLIP_MIN_KEPT 判定在 256..258 帧时整像素回退未裁剪均值)。
        let m = [0.10f32];
        let sig = [0.01f32];
        let (mut sr, mut sg, mut sb, mut sw) = ([0f32], [0f32], [0f32], [0f32]);
        let mut cnt = [0u16];
        for _ in 0..300 {
            clip_sample(&m, &m, &m, &sig, &mut sr, &mut sg, &mut sb, &mut sw, &mut cnt,
                        0, 1.0, 0.10, 0.10, 0.10, 2.5, true);
        }
        assert_eq!(cnt[0], 300);
        assert!((sr[0] / sw[0] - 0.10).abs() < 1e-6);
    }

    #[test]
    fn sky_filtered_or_guards_star_count() {
        // 地景模型: 地平线在 y=500 (h=1000), 上空星保留、地面灯过滤;
        // 过滤后 <20 星时保留原表不饿死对齐。
        let model = Model {
            horizon: vec![500.0; 1000],
            all_sky: false,
            w: 1000,
            h: 1000,
            median_horizon: 500.0,
            cell_mask: None,
            cell: 100,
            gw: 10,
            gh: 10,
            boundary_fill: false,
        };
        let mk = |x: f32, y: f32| Star { x, y, value: 1.0, peak: 1.0, area: 5 };
        let mut stars: Vec<Star> = (0..30).map(|i| mk(50.0 + i as f32 * 30.0, 100.0)).collect();
        stars.extend((0..5).map(|i| mk(100.0 + i as f32 * 100.0, 900.0)));
        let f = sky_filtered_or(&stars, &model);
        assert_eq!(f.len(), 30, "地面 5 颗应被过滤");
        let few: Vec<Star> = (0..10).map(|i| mk(50.0 + i as f32 * 30.0, 100.0))
            .chain((0..5).map(|_| mk(100.0, 900.0))).collect();
        assert_eq!(sky_filtered_or(&few, &model).len(), 15, "过滤后 <20 保留原表");
    }
}

#[cfg(test)]
mod b07_variance_winsor_tests {
    use super::*;

    // 确定性伪噪声: 无外部依赖, 均值约 0、幅度约 1。
    fn noise(i: usize) -> f32 {
        let x = ((i as f64) * 12.9898).sin() * 43758.5453;
        ((x - x.floor()) as f32 - 0.5) * 3.4641 // 近似单位方差均匀分布
    }

    #[test]
    fn shifted_variance_beats_legacy_in_bright_low_sigma() {
        // 亮区 mu=0.8, sigma=0.001 (sigma/mu=0.00125): 旧 f32
        // E[X^2]-E[X]^2 抵消严重, 首样本偏移应接近真值。
        let n = 100usize;
        let (mut sr, mut sg, mut sb, mut sw) = ([0f32], [0f32], [0f32], [0f32]);
        let mut sq_legacy = [0f32];
        let mut sq_shift = [0f32];
        let mut k = [f32::NAN];
        let mut sr2 = [0f32]; let mut sg2 = [0f32]; let mut sb2 = [0f32]; let mut sw2 = [0f32];
        for i in 0..n {
            let v = 0.8 + if i % 2 == 0 { 0.001 } else { -0.001 };
            stage_sample(&mut sr, &mut sg, &mut sb, &mut sw, Some(&mut sq_legacy), None, 0, 1.0, v, v, v);
            stage_sample(&mut sr2, &mut sg2, &mut sb2, &mut sw2, Some(&mut sq_shift), Some(&mut k), 0, 1.0, v, v, v);
        }
        let mean = sr[0] as f64 / sw[0] as f64;
        let var_legacy = sq_legacy[0] as f64 / sw[0] as f64 - mean * mean;
        let dmean = mean - k[0] as f64;
        let var_shift = sq_shift[0] as f64 / sw2[0] as f64 - dmean * dmean;
        let true_var = 1e-6f64;
        assert!((var_shift / true_var - 1.0).abs() < 0.02,
            "shifted var {var_shift:e} vs true {true_var:e}");
        assert!((var_legacy / true_var - 1.0).abs() > (var_shift / true_var - 1.0).abs(),
            "legacy var {var_legacy:e} should be worse than shifted {var_shift:e}");
    }

    // 单像素 Winsorized 全流程模拟 (与带内实现同公式/初值/上限)。
    fn winsor_pixel(samples: &[[f32; 3]], iters: usize, cap_f: f32) -> ([f32; 3], [f32; 4], usize, [f32; 3]) {
        let n = samples.len() as f32;
        let mut cen = [0f32; 3];
        for s in samples { for c in 0..3 { cen[c] += s[c] / n; } }
        let cen_l = 0.299 * cen[0] + 0.587 * cen[1] + 0.114 * cen[2];
        let var_l: f32 = samples.iter().map(|s| {
            let l = 0.299 * s[0] + 0.587 * s[1] + 0.114 * s[2];
            (l - cen_l) * (l - cen_l) / n
        }).sum();
        let floor = 0.0026f32;
        let sig_l0 = var_l.sqrt() * unbiased_corr(samples.len() as i32) as f32 + floor;
        let mut sig = [sig_l0 * 1.35, sig_l0 * 1.35, sig_l0 * 1.35, sig_l0];
        if cap_f > 0.0 {
            // noise_sig 近似干净背景 sigma+floor, bg=0.02
            let cap = cap_f * 0.0066 * (cen_l.max(0.0) / 0.02).max(1.0).sqrt();
            if sig[3] > cap {
                let f = cap / sig[3];
                for c in 0..4 { sig[c] *= f; }
            }
        }
        let corr = winsor_corr(1.5) * unbiased_corr(samples.len() as i32);
        for _ in 0..iters {
            let mut sd = [0f32; 3];
            let mut sq = [0f32; 4];
            let mut sw = 0f32;
            let cl = 0.299 * cen[0] + 0.587 * cen[1] + 0.114 * cen[2];
            for s in samples {
                let lum = 0.299 * s[0] + 0.587 * s[1] + 0.114 * s[2];
                let xs = [s[0], s[1], s[2], lum];
                let cs = [cen[0], cen[1], cen[2], cl];
                for c in 0..4 {
                    let lim = 1.5 * sig[c].abs();
                    let d = (xs[c] - cs[c]).clamp(-lim, lim);
                    if c < 3 { sd[c] += d; }
                    sq[c] += d * d;
                }
                sw += 1.0;
            }
            winsor_update_pixel(&mut cen, &mut sig, sd, sq, sw, corr, floor);
        }
        let cen_v = [vec![cen[0]], vec![cen[1]], vec![cen[2]]];
        let sig_v = [vec![sig[0]], vec![sig[1]], vec![sig[2]], vec![sig[3]]];
        let (mut sr, mut sg, mut sb, mut sw) = ([0f32], [0f32], [0f32], [0f32]);
        let mut cnt = [0u16];
        let mut kept = 0usize;
        for s in samples {
            if clip_sample_winsor(&cen_v, &sig_v, &mut sr, &mut sg, &mut sb, &mut sw,
                                  &mut cnt, 0, 1.0, s[0], s[1], s[2], 2.5, true) {
                kept += 1;
            }
        }
        let mean = if sw[0] > 0.0 { [sr[0] / sw[0], sg[0] / sw[0], sb[0] / sw[0]] } else { cen };
        (cen, sig, kept, mean)
    }

    #[test]
    fn winsor_rejects_masked_wing_that_legacy_keeps() {
        // 26 帧背景 (mu=0.02, sigma=0.004) + 强离群 +0.30 (卫星核)
        // + 翼部 +0.03: 旧单遍 sigma 被抬高, 翼部漏检; Winsorized
        // 2 轮 + 初值上限应双拒, 且保留均值接近背景真值。
        let mut samples: Vec<[f32; 3]> = (0..26)
            .map(|i| { let v = 0.02 + 0.004 * noise(i); [v, v, v] })
            .collect();
        samples.push([0.32, 0.32, 0.32]);
        samples.push([0.05, 0.05, 0.05]);
        // legacy
        let n = samples.len() as f32;
        let mean = samples.iter().map(|s| s[0]).sum::<f32>() / n;
        let var = samples.iter().map(|s| (s[0] - mean).powi(2)).sum::<f32>() / n;
        let sig = var.sqrt() + 0.0026;
        let (mut sr, mut sg, mut sb, mut sw) = ([0f32], [0f32], [0f32], [0f32]);
        let mut cnt = [0u16];
        let m = [mean];
        let sgma = [sig];
        let mut legacy_kept = 0;
        for s in &samples {
            if clip_sample(&m, &m, &m, &sgma, &mut sr, &mut sg, &mut sb, &mut sw,
                           &mut cnt, 0, 1.0, s[0], s[1], s[2], 2.5, true) {
                legacy_kept += 1;
            }
        }
        assert_eq!(legacy_kept, 27, "legacy 应漏检翼部 (只拒强离群)");
        let (_cen, _sig, kept2, mean2) = winsor_pixel(&samples, 2, 2.0);
        assert_eq!(kept2, 26, "winsor 2 轮应双拒");
        assert!((mean2[0] - 0.02).abs() < 0.002, "保留均值 {mean2:?} 应近背景");
        let (_c, _s, kept1, _m) = winsor_pixel(&samples, 1, 0.0);
        assert!(kept1 >= 27, "无上限 1 轮翼部仍漏 (记录收敛速度, kept={kept1})");
    }

    #[test]
    fn winsor_per_channel_rejects_pure_red_cosmic() {
        // 纯红宇宙线: 亮度增量仅 0.299*delta, 分通道 sigma 应拒。
        let mut samples: Vec<[f32; 3]> = (0..28)
            .map(|i| { let v = 0.02 + 0.004 * noise(i + 100); [v, v, v] })
            .collect();
        samples[7] = [0.20, 0.02, 0.02];
        let (_cen, sig, kept, mean) = winsor_pixel(&samples, 2, 2.0);
        assert_eq!(kept, 27);
        assert!(sig[0] < 0.02, "R 通道 sigma 应去掩蔽: {sig:?}");
        assert!((mean[0] - 0.02).abs() < 0.002);
    }

    #[test]
    fn winsor_clean_pixel_keeps_nearly_all() {
        let samples: Vec<[f32; 3]> = (0..28)
            .map(|i| { let v = 0.02 + 0.004 * noise(i + 200); [v, v, v] })
            .collect();
        let (_cen, _sig, kept, _mean) = winsor_pixel(&samples, 2, 2.0);
        assert!(kept >= 27, "干净像素误拒过多 kept={kept}");
    }

    #[test]
    fn winsor_count_survives_300_frames() {
        let cen = [vec![0.10f32], vec![0.10], vec![0.10]];
        let sig = [vec![0.01f32], vec![0.01], vec![0.01], vec![0.01]];
        let (mut sr, mut sg, mut sb, mut sw) = ([0f32], [0f32], [0f32], [0f32]);
        let mut cnt = [0u16];
        for _ in 0..300 {
            assert!(clip_sample_winsor(&cen, &sig, &mut sr, &mut sg, &mut sb, &mut sw,
                                       &mut cnt, 0, 1.0, 0.10, 0.10, 0.10, 2.5, true));
        }
        assert_eq!(cnt[0], 300);
    }

    #[test]
    fn winsor_corr_and_unbiased_values() {
        assert!((winsor_corr(1.5) - 1.134).abs() < 0.002);
        assert!((winsor_corr(3.0) - 1.0025).abs() < 0.002);
        assert!((unbiased_corr(28) - (28.0f64 / 27.0).sqrt()).abs() < 1e-12);
        assert_eq!(unbiased_corr(1), 1.0);
    }
}
