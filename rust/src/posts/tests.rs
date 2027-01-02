//! 原 posts.rs 尾部单测 (随拆分集中于此, use crate::posts::*)

#[cfg(test)]
mod chroma_nr_tests {
    use crate::posts::*;

    #[test]
    fn gains_level0_is_baseline_and_levels_are_monotone() {
        assert_eq!(chroma_gains(0), [0.10, 0.30, 0.60, 0.88, 0.90]); // v68.27 基线档弱化
        assert_eq!(chroma_gains(-5), chroma_gains(0));
        assert_eq!(chroma_gains(99), chroma_gains(0));
        for lv in 1..=3 {
            let (a, b) = (chroma_gains(lv - 1), chroma_gains(lv));
            for k in 0..5 {
                assert!(b[k] <= a[k] + 1e-9, "level {} band {} not tighter", lv, k);
            }
        }
    }
}

#[cfg(test)]
mod spike_fast_tests {
    use crate::posts::*;
    use crate::store::F32;

    struct Lcg(u64);
    impl Lcg {
        fn u(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
        }
    }

    fn run(f: fn(&mut BandStore, [i32; 3], i32, i32, i32) -> PRes<i32>, planes: &[Vec<f32>; 3], w: i32, h: i32, tag: &str)
        -> (i32, [Vec<f32>; 3]) {
        let dir = std::env::temp_dir().join(format!("sf_spike_{}_{}", std::process::id(), tag));
        std::fs::create_dir_all(&dir).unwrap();
        let mut st = BandStore::new(&dir, "t", w, h).unwrap();
        let mut ids = [-1i32; 3];
        for c in 0..3 {
            ids[c] = st.alloc(F32).unwrap();
            let mut y0 = 0;
            while y0 < h {
                let rows = 256.min(h - y0);
                st.write_band_f(ids[c], y0, &planes[c][(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 256;
            }
        }
        let n = f(&mut st, ids, -1, w, h).unwrap();
        let mut out = [vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize], vec![0f32; (w * h) as usize]];
        for c in 0..3 {
            let mut y0 = 0;
            while y0 < h {
                let rows = 256.min(h - y0);
                st.read_band_f(ids[c], y0, &mut out[c][(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 256;
            }
        }
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
        (n, out)
    }

    #[test]
    fn fast_prefilter_is_bit_identical_to_reference() {
        let (w, h) = (700i32, 600i32); // 跨 3 个 256 行带, 含边缘
        let mut r = Lcg(12345);
        let mut planes: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            planes[c] = (0..(w * h) as usize).map(|_| 0.05 + 0.01 * (r.u() - 0.5)).collect();
        }
        // 平滑星点 (邻居同步抬升) + 单通道热点 + 去马赛克式小十字 + 边缘热点
        for k in 0..60 {
            let (cx, cy) = ((r.u() * (w as f32 - 8.0)) as i32 + 4, (r.u() * (h as f32 - 8.0)) as i32 + 4);
            for dy in -3..=3i32 {
                for dx in -3..=3i32 {
                    let a = 0.4 * (-((dx * dx + dy * dy) as f32) / 2.0).exp();
                    for c in 0..3 {
                        planes[c][((cy + dy) * w + cx + dx) as usize] += a;
                    }
                }
            }
            let c = k % 3;
            let (hx, hy) = ((r.u() * (w as f32 - 4.0)) as i32 + 2, (r.u() * (h as f32 - 4.0)) as i32 + 2);
            planes[c][(hy * w + hx) as usize] += 0.3 + r.u();
            if k % 2 == 0 {
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    planes[c][((hy + dy) * w + hx + dx) as usize] += 0.08;
                }
            }
        }
        for &(x, y, c) in &[(0, 0, 0usize), (w - 1, 0, 1), (0, h - 1, 2), (w - 1, h - 1, 0), (5, 255, 1), (5, 256, 1), (9, 511, 2)] {
            planes[c][(y * w + x) as usize] += 0.7;
        }
        let t0 = std::time::Instant::now();
        let (n_ref, ref_out) = run(clean_spikes_s_reference_wrapper, &planes, w, h, "ref");
        let t_ref = t0.elapsed().as_secs_f64();
        let t1 = std::time::Instant::now();
        let (n_new, new_out) = run(clean_spikes_s_wrapper, &planes, w, h, "new");
        eprintln!("尖峰清理耗时: 原实现 {:.2}s, 快速否决 {:.2}s", t_ref, t1.elapsed().as_secs_f64());
        assert!(n_ref > 20, "测试夹具应当触发足够多替换, 实际 {}", n_ref);
        assert_eq!(n_ref, n_new);
        for c in 0..3 {
            assert!(
                ref_out[c].iter().zip(new_out[c].iter()).all(|(a, b)| a.to_bits() == b.to_bits()),
                "通道 {} 输出与原实现不逐位一致",
                c
            );
        }
    }

    fn clean_spikes_s_reference_wrapper(st: &mut BandStore, p: [i32; 3], pr: i32, w: i32, h: i32) -> PRes<i32> {
        clean_spikes_s_reference(st, p, pr, w, h)
    }
    fn clean_spikes_s_wrapper(st: &mut BandStore, p: [i32; 3], pr: i32, w: i32, h: i32) -> PRes<i32> {
        clean_spikes_s(st, p, pr, w, h)
    }
}

#[cfg(test)]
mod meteor_veto_tests {
    #[test]
    fn disc_mask_band_covers_disc_only_in_band() {
        let (w, y0, rows) = (40, 10, 8);
        let m = crate::posts::disc_mask_band(&[(20.0, 14.0, 3.0), (5.0, 100.0, 4.0)], w, y0, rows);
        assert!(m[((14 - y0) * w + 20) as usize]);
        assert!(!m[((14 - y0) * w + 26) as usize]);
        // 第二个圆在带外, 不应有任何覆盖
        assert!(!m[((10 - y0) * w + 5) as usize]);
        assert_eq!(m.iter().filter(|&&b| b).count() > 20, true);
    }

    use crate::posts::*;
    use crate::store::{F32, U8};

    fn write_plane(st: &mut BandStore, id: i32, p: &[f32], w: i32, h: i32) {
        let mut y0 = 0;
        while y0 < h {
            let rows = 128.min(h - y0);
            st.write_band_f(id, y0, &p[(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
            y0 += 128;
        }
    }

    /// 错位星点 (max≫mean 的小团) 被否决圆盘保护; 远处的线状瞬变仍被融合。
    #[test]
    fn star_veto_protects_stars_but_keeps_meteor_line() {
        let (w, h) = (400i32, 400i32);
        let n = (w * h) as usize;
        let mean = vec![0.05f32; n];
        let mut mx = mean.clone();
        for y in 98..103 {
            for x in 98..103 {
                mx[(y * w + x) as usize] = 0.5; // 星点: 5×5 团
            }
        }
        for x in 200..260 {
            for y in 299..302 {
                mx[(y * w + x) as usize] = 0.5; // 流星: 3 px 宽线
            }
        }
        let bgp = vec![0.05f32; n];
        let run = |veto: &[(f32, f32, f32)], tag: &str| -> Vec<f32> {
            let dir = std::env::temp_dir().join(format!("sf_mv_{}_{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let mut st = BandStore::new(&dir, "t", w, h).unwrap();
            let mut pm = [0i32; 3];
            let mut px = [0i32; 3];
            let mut pb = [0i32; 3];
            for c in 0..3 {
                pm[c] = st.alloc(F32).unwrap();
                px[c] = st.alloc(F32).unwrap();
                pb[c] = st.alloc(F32).unwrap();
                write_plane(&mut st, pm[c], &mean, w, h);
                write_plane(&mut st, px[c], &mx, w, h);
                write_plane(&mut st, pb[c], &bgp, w, h);
            }
            let pc = st.alloc(U8).unwrap();
            let full = vec![255u8; n];
            let mut y0 = 0;
            while y0 < h {
                let rows = 128.min(h - y0);
                st.write_band_b(pc, y0, &full[(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 128;
            }
            let pch = st.alloc_zeroed(U8).unwrap();
            blend_meteor_cov_s(&mut st, pm, px, pc, pb, pch, w, h, 0.005, veto, -1, 0.0, -1, 0.0, 16).unwrap();
            let mut out = vec![0f32; n];
            let mut y0 = 0;
            while y0 < h {
                let rows = 128.min(h - y0);
                st.read_band_f(pm[1], y0, &mut out[(y0 * w) as usize..((y0 + rows) * w) as usize], rows).unwrap();
                y0 += 128;
            }
            drop(st);
            let _ = std::fs::remove_dir_all(&dir);
            out
        };
        let star = (100 * w + 100) as usize;
        let line = (300 * w + 230) as usize;
        let no_veto = run(&[], "a");
        assert!(no_veto[star] > 0.4, "无否决时星点应被融合 (前提): {}", no_veto[star]);
        assert!(no_veto[line] > 0.4);
        let with = run(&[(100.0, 100.0, 8.0)], "b");
        assert!((with[star] - 0.05).abs() < 1e-6, "星点应保持原值: {}", with[star]);
        assert!(with[line] > 0.4, "流星线应仍被注入: {}", with[line]);
    }

    /// 纯天空像素: 仅略超旧阈值的小团 (≈7σ) 被加严规则挡掉; 关闭规则时仍会注入。
    #[test]
    fn sky_strict_blocks_marginal_sky_spikes() {
        let (w, h) = (200i32, 200i32);
        let n = (w * h) as usize;
        let mean = vec![0.005f32; n];
        let mut mx = mean.clone();
        for y in 98..103 {
            for x in 98..103 {
                mx[(y * w + x) as usize] = 0.04; // 超出 0.035 = 7σ (σ=0.005)
            }
        }
        let bgp = mean.clone();
        let run = |sky: f32, tag: &str| -> f32 {
            let dir = std::env::temp_dir().join(format!("sf_sky_{}_{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let mut st = BandStore::new(&dir, "t", w, h).unwrap();
            let mut pm = [0i32; 3];
            let mut px = [0i32; 3];
            let mut pb = [0i32; 3];
            for c in 0..3 {
                pm[c] = st.alloc(F32).unwrap();
                px[c] = st.alloc(F32).unwrap();
                pb[c] = st.alloc(F32).unwrap();
                write_plane(&mut st, pm[c], &mean, w, h);
                write_plane(&mut st, px[c], &mx, w, h);
                write_plane(&mut st, pb[c], &bgp, w, h);
            }
            let pc = st.alloc(U8).unwrap();
            let full = vec![255u8; n];
            st.write_band_b(pc, 0, &full[..(128 * w) as usize], 128).unwrap();
            st.write_band_b(pc, 128, &full[(128 * w) as usize..], h - 128).unwrap();
            let pch = st.alloc_zeroed(U8).unwrap();
            blend_meteor_cov_s(&mut st, pm, px, pc, pb, pch, w, h, 0.005, &[], -1, sky, -1, 0.0, 16).unwrap();
            let mut out = vec![0f32; n];
            st.read_band_f(pm[1], 0, &mut out[..(128 * w) as usize], 128).unwrap();
            st.read_band_f(pm[1], 128, &mut out[(128 * w) as usize..], h - 128).unwrap();
            drop(st);
            let _ = std::fs::remove_dir_all(&dir);
            out[(100 * w + 100) as usize]
        };
        assert!(run(0.0, "off") > 0.03, "关闭加严时应注入 (前提)");
        assert!((run(8.0, "on") - 0.005).abs() < 1e-6, "加严后应保持天空值");
    }

    /// 纯天空像素: 超出量相对"自身帧间σ"过小 (噪声尾/抖动像素) 被挡; 真正的单帧尖峰 (自身σ小) 保留。
    #[test]
    fn sky_ratio_blocks_noisy_pixels_but_keeps_single_frame_spike() {
        let (w, h) = (200i32, 200i32);
        let n = (w * h) as usize;
        let mean = vec![0.005f32; n];
        let mut mx = mean.clone();
        for y in 98..103 {
            for x in 98..103 {
                mx[(y * w + x) as usize] = 0.07; // 超出 0.065 = 13σ(全局 0.005), 过 8σ 门
            }
        }
        let bgp = mean.clone();
        let run = |sig_val: f32, tag: &str| -> f32 {
            let dir = std::env::temp_dir().join(format!("sf_skyr_{}_{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let mut st = BandStore::new(&dir, "t", w, h).unwrap();
            let mut pm = [0i32; 3];
            let mut px = [0i32; 3];
            let mut pb = [0i32; 3];
            for c in 0..3 {
                pm[c] = st.alloc(F32).unwrap();
                px[c] = st.alloc(F32).unwrap();
                pb[c] = st.alloc(F32).unwrap();
                write_plane(&mut st, pm[c], &mean, w, h);
                write_plane(&mut st, px[c], &mx, w, h);
                write_plane(&mut st, pb[c], &bgp, w, h);
            }
            let ps = st.alloc(F32).unwrap();
            write_plane(&mut st, ps, &vec![sig_val; n], w, h);
            let pc = st.alloc(U8).unwrap();
            let full = vec![255u8; n];
            st.write_band_b(pc, 0, &full[..(128 * w) as usize], 128).unwrap();
            st.write_band_b(pc, 128, &full[(128 * w) as usize..], h - 128).unwrap();
            let pch = st.alloc_zeroed(U8).unwrap();
            blend_meteor_cov_s(&mut st, pm, px, pc, pb, pch, w, h, 0.005, &[], -1, 8.0, ps, 5.0, 16).unwrap();
            let mut out = vec![0f32; n];
            st.read_band_f(pm[1], 0, &mut out[..(128 * w) as usize], 128).unwrap();
            st.read_band_f(pm[1], 128, &mut out[(128 * w) as usize..], h - 128).unwrap();
            drop(st);
            let _ = std::fs::remove_dir_all(&dir);
            out[(100 * w + 100) as usize]
        };
        // v67.4.14: 比值按"剔除尖峰帧后的 σ" (frames=16) 计算。
        // 总σ=0.03: 去掉尖峰后 σ≈0.026, 比值 2.5 < 5 → 挡掉 (保持天空值)
        assert!((run(0.03, "noisy") - 0.005).abs() < 1e-6, "高噪声像素的小幅尖峰应被挡");
        // 总σ=0.018 (几乎全部来自尖峰本身): 去掉后 σ≈0.007, 比值 9.7 → 注入。
        // 旧口径 (含尖峰帧) 比值只有 3.6, 会把真流星挡掉。
        assert!(run(0.018, "spike") > 0.06, "单帧尖峰应保留");
    }
}



#[cfg(test)]
mod weak_meteor_geometry_tests {
    use crate::posts::{principal_axis_aspect, WEAK_MIN_ASPECT};

    fn aspect_for_points(points: &[(f64, f64)]) -> f64 {
        let n = points.len() as f64;
        let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
        let my = points.iter().map(|p| p.1).sum::<f64>() / n;
        let cxx = points.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>() / n;
        let cyy = points.iter().map(|p| (p.1 - my).powi(2)).sum::<f64>() / n;
        let cxy = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / n;
        principal_axis_aspect(cxx, cyy, cxy)
    }

    #[test]
    fn elongated_trails_pass_in_horizontal_and_diagonal_directions() {
        let mut horizontal = Vec::new();
        let mut diagonal = Vec::new();
        for t in 0..80 {
            for q in -1..=1 {
                horizontal.push((t as f64, q as f64));
                diagonal.push((t as f64 + q as f64 * 0.7, t as f64 - q as f64 * 0.7));
            }
        }
        assert!(aspect_for_points(&horizontal) >= WEAK_MIN_ASPECT);
        assert!(aspect_for_points(&diagonal) >= WEAK_MIN_ASPECT);
    }

    #[test]
    fn compact_noise_blob_fails_elongation_gate() {
        let mut blob = Vec::new();
        for y in 0..9 {
            for x in 0..9 {
                blob.push((x as f64, y as f64));
            }
        }
        assert!(aspect_for_points(&blob) < WEAK_MIN_ASPECT);
    }
}

#[cfg(test)]
mod v37_chroma_memory_tests {
    use crate::posts::chroma_blur_worker_limit;

    #[test]
    fn chroma_blur_workers_are_capped() {
        assert_eq!(chroma_blur_worker_limit(12, 1_000_000, 0), 4);
        assert_eq!(chroma_blur_worker_limit(1, 1_000_000, 8192), 1);
    }

    #[test]
    fn chroma_blur_large_strips_reduce_workers() {
        let small = chroma_blur_worker_limit(4, 256 * 4096, 640);
        let large = chroma_blur_worker_limit(4, 1024 * 8192, 640);
        assert!(large <= small);
        assert!(large >= 1);
    }
}


#[cfg(test)]
mod v37_dilate_disk_memory_tests {
    use crate::posts::dilate_disk;

    fn reference(src: &[f32], w: i32, h: i32, r: i32) -> Vec<f32> {
        let (w, h) = (w as usize, h as usize);
        let mut halves: Vec<i32> = Vec::new();
        for dy in -r..=r {
            let half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
            if !halves.contains(&half) { halves.push(half); }
        }
        let mut hmax: Vec<Vec<f32>> = Vec::new();
        for &half in &halves {
            let mut hm = vec![0f32; w * h];
            for y in 0..h {
                for x in 0..w {
                    let mut m = 0f32;
                    let x0 = (x as i32 - half).max(0) as usize;
                    let x1 = (x as i32 + half).min(w as i32 - 1) as usize;
                    for xx in x0..=x1 {
                        if src[y * w + xx] > m { m = src[y * w + xx]; }
                    }
                    hm[y * w + x] = m;
                }
            }
            hmax.push(hm);
        }
        let mut out = vec![0f32; w * h];
        for dy in -r..=r {
            let half = ((r * r - dy * dy) as f64).sqrt().floor() as i32;
            let hm = &hmax[halves.iter().position(|&v| v == half).unwrap()];
            for y in 0..h {
                let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                for x in 0..w {
                    if hm[sy * w + x] > out[y * w + x] {
                        out[y * w + x] = hm[sy * w + x];
                    }
                }
            }
        }
        out
    }

    #[test]
    fn reused_workspace_is_bit_identical_to_original_disk_dilation() {
        let (w, h) = (37i32, 29i32);
        let src: Vec<f32> = (0..(w * h) as usize)
            .map(|i| (((i * 7919 + 17) % 997) as f32) / 997.0)
            .collect();
        for r in [1, 2, 6, 12, 14] {
            assert_eq!(dilate_disk(&src, w, h, r), reference(&src, w, h, r), "radius {r}");
        }
    }

    #[test]
    fn reused_workspace_preserves_edge_peak_and_zero_field() {
        let (w, h) = (11i32, 9i32);
        let mut src = vec![0.0f32; (w * h) as usize];
        src[0] = 1.0;
        src[(h as usize - 1) * w as usize + w as usize - 1] = 0.75;
        for r in [1, 4, 8] {
            assert_eq!(dilate_disk(&src, w, h, r), reference(&src, w, h, r));
        }
        assert!(dilate_disk(&vec![0.0; (w * h) as usize], w, h, 5).iter().all(|&v| v == 0.0));
    }
}

#[cfg(test)]
mod mw_micro_bench {
    use crate::posts::*;
    #[test]
    #[ignore]
    fn bench_mw_kernels() {
        let (w, h) = (3072i32, 704i32);
        let src: Vec<f32> = (0..(w * h) as usize).map(|i| if i % 997 == 0 { 1.0 } else { 0.0 }).collect();
        let t = std::time::Instant::now();
        let _ = dilate_disk(&src, w, h, 12);
        eprintln!("BENCH dilate_disk r12: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let _ = dilate_disk(&src, w, h, 14);
        eprintln!("BENCH dilate_disk r14: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        for r in [10, 32, 96, 288] {
            let _ = box_blur(&src, w, h, r);
        }
        eprintln!("BENCH box_blur x4: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let _ = soft_strip(&vec![0u8; (w * h) as usize], w, h);
        eprintln!("BENCH soft_strip: {:.3}s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let _ = sector_median_ref(&src, w, h, 0, 288, 128, 112, 8);
        eprintln!("BENCH sector_median_ref: {:.3}s", t.elapsed().as_secs_f64());
    }
}

#[cfg(test)]
mod purple_tone_tests {
    use crate::posts::{adaptive_tone_ratios, defringe_pixel, TONE_RATIO_B, TONE_RATIO_R};
    #[test]
    fn tone_ratio_display_is_neutral_blue_grey() {
        // v68.29: 正常档线性目标经 mode1 gamma 后显示约 0.95/1.07
        // (饱和回补后约 0.94/1.09), 对齐 Sequator/Siril 中性区,
        // 不再 v68.27 的 B/G 约 1.15 偏蓝。
        let e = 0.95 / 2.2;
        let rg = TONE_RATIO_R.powf(e);
        let bg = TONE_RATIO_B.powf(e);
        assert!((0.90..=0.97).contains(&rg), "R/G display={}", rg);
        assert!((1.03..=1.10).contains(&bg), "B/G display={}", bg);
    }
    #[test]
    fn adaptive_ratios_dome_vs_normal_vs_blue() {
        // FarmDrill 原始背景 (红缺失绿穹): 满分光穹档, R 抬 B 不降
        let (r, b, dome) = adaptive_tone_ratios([0.013833, 0.019863, 0.021406]);
        assert!(dome > 0.99, "dome={}", dome);
        assert!((r - 0.95).abs() < 0.01 && (b - 1.34).abs() < 0.01, "{}/{}", r, b);
        // NGC7000 原始近中性 / M45 红偏: 正常档
        for bgv in [[0.063839, 0.062544, 0.063353], [0.004407, 0.002591, 0.002862]] {
            let (r, b, dome) = adaptive_tone_ratios(bgv);
            assert!(dome < 0.01, "dome={}", dome);
            assert!((r - 0.88).abs() < 0.01 && (b - 1.16).abs() < 0.01, "{}/{}", r, b);
        }
        // SmallTree 原始 0.84/1.06: 近正常档, 不被误判光穹
        let (_, b, dome) = adaptive_tone_ratios([0.009007, 0.010706, 0.011331]);
        assert!(dome < 0.05 && b < 1.18, "dome={} b={}", dome, b);
        // 蓝偏场景 (原始 B/G 高, 如手机 JPG): 不算绿穹, B 目标下调
        let (_, b, dome) = adaptive_tone_ratios([0.006, 0.010, 0.020]);
        assert!(dome < 0.01 && (b - 1.16).abs() < 0.01, "dome={} b={}", dome, b);
    }
    #[test]
    fn defringe_post_pixel() {
        let (r, b) = defringe_pixel(72.0, 33.0, 83.0);
        assert!(r - 33.0 < 10.0, "r={}", r);
        assert!(b - 33.0 < 10.0, "b={}", b);
        // 天空/辉光带不触发
        assert_eq!(defringe_pixel(66.0, 70.0, 74.0), (66.0, 74.0));
        assert_eq!(defringe_pixel(122.0, 116.0, 103.0), (122.0, 103.0));
    }
}

#[cfg(test)]
mod highlight_detail_tests {
    use crate::posts::*;

    #[test]
    fn highlight_desat_kills_magenta_shoulder_keeps_dark() {
        // M45 实测肩部品红像素 (232,154,186): 去饱和后 G 明显抬升、
        // 通道差收敛; 暗像素与强度 0 逐值不变。
        let o = highlight_desat_pixel([232.0, 154.0, 186.0], 1.0);
        assert!(o[1] > 190.0, "g={}", o[1]);
        assert!(o[0] - o[1] < 40.0, "r-g={}", o[0] - o[1]);
        // 削顶品红星核转近白, 不压暗成灰甜甜圈
        let core = highlight_desat_pixel([255.0, 0.0, 255.0], 1.0);
        assert!(core[1] > 220.0 && core[0] > 240.0, "{:?}", core);
        assert_eq!(highlight_desat_pixel([60.0, 66.0, 75.0], 1.0), [60.0, 66.0, 75.0]);
        // v68.34 翼部淡青像素 (139,147,165): 通道差收敛但不压平
        let wing = highlight_desat_pixel([139.0, 147.0, 165.0], 1.0);
        assert!(wing[2] - wing[0] < 22.0 && wing[2] > wing[0], "{:?}", wing);
        assert_eq!(highlight_desat_pixel([232.0, 154.0, 186.0], 0.0), [232.0, 154.0, 186.0]);
        // 白芯保持近白
        let w = highlight_desat_pixel([255.0, 250.0, 245.0], 1.0);
        assert!(w[0] > 245.0 && w[1] > 245.0 && w[2] > 240.0, "{:?}", w);
    }

    #[test]
    fn purple_desat_kills_halo_keeps_nebula_pink_and_dark() {
        // M45 肩部紫晕像素 (155,140,160): exc=15 在带内, 紫晕项
        // 把 min(R,B)-G 从 15 压到 <8; purple=0 与旧式逐值一致。
        let o = highlight_desat_pixel_purple([155.0, 140.0, 160.0], 1.0, 1.0);
        assert!(o[0].min(o[2]) - o[1] < 8.0, "{:?}", o);
        assert_eq!(
            highlight_desat_pixel_purple([155.0, 140.0, 160.0], 1.0, 0.0),
            highlight_desat_pixel([155.0, 140.0, 160.0], 1.0)
        );
        // 星云粉 exc=60 超出带外: 紫晕项退出, 与旧式一致 (不吃 Hα)
        assert_eq!(
            highlight_desat_pixel_purple([200.0, 120.0, 180.0], 1.0, 1.0),
            highlight_desat_pixel([200.0, 120.0, 180.0], 1.0)
        );
        // 暗像素不动
        assert_eq!(
            highlight_desat_pixel_purple([60.0, 55.0, 65.0], 1.0, 1.0),
            [60.0, 55.0, 65.0]
        );
    }

    #[test]
    fn purple_cap_caps_halo_exc_keeps_pink_dark_and_core() {
        // M45 残留紫晕中位像素 (166,144,158) exc=14: cap=8 后
        // exc 压到 ~8 (mx 门全开), R/B 不动。
        let o = purple_cap_pixel([166.0, 144.0, 158.0], 8.0);
        assert!((o[0].min(o[2]) - o[1] - 8.0).abs() < 0.01, "{:?}", o);
        assert_eq!([o[0], o[2]], [166.0, 158.0]);
        // 星云粉 exc=60 带外退出 (不吃 Hα); 暗像素/星核白区不动;
        // cap<=0 逐值不变 (回旧锚)。
        assert_eq!(purple_cap_pixel([200.0, 120.0, 180.0], 8.0), [200.0, 120.0, 180.0]);
        assert_eq!(purple_cap_pixel([60.0, 55.0, 65.0], 8.0), [60.0, 55.0, 65.0]);
        assert_eq!(purple_cap_pixel([250.0, 230.0, 248.0], 8.0), [250.0, 230.0, 248.0]);
        assert_eq!(purple_cap_pixel([166.0, 144.0, 158.0], 0.0), [166.0, 144.0, 158.0]);
        // exc 已在 cap 内不动
        assert_eq!(purple_cap_pixel([100.0, 95.0, 102.0], 8.0), [100.0, 95.0, 102.0]);
    }

    #[test]
    fn unsharp_lum_delta_caps_undershoot() {
        // 亮星邻域: lum 60 blur 160 amount 0.3 旧下冲 -30 (黑月牙),
        // 钳制后 -6; 正增量不钳。
        assert_eq!(unsharp_lum_delta(60.0, 160.0, 0.3, 6.0), -6.0);
        assert!((unsharp_lum_delta(200.0, 100.0, 0.3, 6.0) - 30.0).abs() < 1e-4);
        assert!((unsharp_lum_delta(90.0, 100.0, 0.3, 6.0) + 3.0).abs() < 1e-4);
    }
    #[test]
    fn ds_asinh_pivot_anchor_slope_and_rolloff() {
        // 背景锚 t=1 -> disp; 默认 B=21 (v68.42 M45 线定版) 时
        // +11% 星云抬升约 10.5 级 (旧幂枢轴约 4, B=14 约 7);
        // 高光软压缩单调且不爆 255; 黑点 t=0 为低值非负。
        assert_eq!(TONE_DS_ASINH_B, 21.0);
        assert!((ds_asinh_pivot(1.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) - 62.0).abs() < 1e-9);
        let neb = ds_asinh_pivot(1.11, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) - 62.0;
        assert!(neb > 9.0 && neb < 11.0, "neb={}", neb);
        assert!(ds_asinh_pivot(0.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) < 35.0);
        assert!(ds_asinh_pivot(100.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) < 230.0);
        assert!(ds_asinh_pivot(2.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S) > ds_asinh_pivot(1.0, 62.0, TONE_DS_ASINH_B, TONE_DS_ASINH_S));
    }
    #[test]
    fn ds_bg_sub_k_adaptive_bright_vs_dark_sky() {
        // v68.37 标定点 + v68.38 B=20/k 钳 0.42: M42 亮天空
        // rel 0.00128 -> k 钳 0.42; 子集 rel 0.00712 -> k 约 0.38;
        // M45 暗天空 rel 0.080 -> k=0 (颗粒已达上限, 不扰动);
        // 无噪声估计 -> 0。
        if std::env::var("SF_DS_BG_SUB").is_err() {
            // v68.34 合并: B=21 (M45 线) + hp_cap 7.6/k 钳 0.55/
            // 悬崖平滑 (M42 线); k=1-200*rel/7.6。
            let k42 = ds_bg_sub_k(Some(0.00128));
            assert!((k42 - 0.55).abs() < 1e-9, "k42={}", k42);
            let k42sub = ds_bg_sub_k(Some(0.00712));
            assert!(k42sub > 0.50 && k42sub <= 0.55, "k42sub={}", k42sub);
            assert!((ds_bg_sub_k(Some(0.00987)) - 0.55).abs() < 1e-9);
            // 子集 rel 0.0192 不再悬崖归零: k 约 0.495。
            let ksub = ds_bg_sub_k(Some(0.0192));
            assert!(ksub > 0.45 && ksub < 0.55, "ksub={}", ksub);
            // 中间 rel 平滑收: rel 0.03 -> k_raw 0.211 -> 0.148。
            let kmid = ds_bg_sub_k(Some(0.03));
            assert!(kmid > 0.10 && kmid < 0.20, "kmid={}", kmid);
            assert_eq!(ds_bg_sub_k(Some(0.080)), 0.0);
            assert_eq!(ds_bg_sub_k(None), 0.0);
            assert_eq!(ds_bg_sub_k(Some(0.0)), 0.0);
        }
    }
    #[test]
    fn ds_dome_factor_and_flat_scale_gates() {
        // v68.44 + v68.34 合并重标定 (24-40): M45 合并 spread
        // 12.3 / M42 合并 22.2 必须零触发; NGC7000 43.2 满
        // 触发; corr 偏差 M45 0.11/M42 0.066/NGC 0.335。
        assert_eq!(ds_dome_factor(12.3), 0.0);
        assert_eq!(ds_dome_factor(22.2), 0.0);
        assert_eq!(ds_dome_factor(24.0), 0.0);
        assert_eq!(ds_dome_factor(40.0), 1.0);
        assert_eq!(ds_dome_factor(43.2), 1.0);
        let mid = ds_dome_factor(32.0);
        assert!(mid > 0.4 && mid < 0.6, "mid={}", mid);
        assert_eq!(ds_flat_scale(0.066), 0.5);
        assert_eq!(ds_flat_scale(0.11), 0.5);
        assert_eq!(ds_flat_scale(0.14), 0.5);
        assert!((ds_flat_scale(0.335) - 0.625).abs() < 1e-9);
        let fm = ds_flat_scale(0.22);
        assert!(fm > 0.55 && fm < 0.60, "fm={}", fm);
    }
    #[test]
    fn robust_plane_cells_rejects_nebula_bump_keeps_gradient() {
        // 真梯度: 左 0.9 -> 右 1.1 (ref=1), 中部两格星云 +25% 离群。
        let mut cell = [[0f64; 4]; 3];
        for gy in 0..3 {
            for gx in 0..4 {
                cell[gy][gx] = 0.9 + 0.2 * (gx as f64 / 3.0);
            }
        }
        cell[1][1] += 0.25;
        cell[1][2] += 0.25;
        let fit = robust_plane_cells(&cell, 1.0).expect("fit");
        // 星云格拟合值贴近梯度面 (~0.967/1.033), 不追 +25% 超额
        assert!((fit[1][1] - 0.967).abs() < 0.03, "fit11={}", fit[1][1]);
        assert!((fit[1][2] - 1.033).abs() < 0.03, "fit12={}", fit[1][2]);
        // 梯度两端保留
        assert!((fit[0][0] - 0.9).abs() < 0.03, "fit00={}", fit[0][0]);
        assert!((fit[2][3] - 1.1).abs() < 0.03, "fit23={}", fit[2][3]);
        // 纯平场: 拟合恒等
        let flat = [[0.05f64; 4]; 3];
        let fit = robust_plane_cells(&flat, 0.05).expect("fit flat");
        for gy in 0..3 {
            for gx in 0..4 {
                assert!((fit[gy][gx] - 0.05).abs() < 1e-9);
            }
        }
    }
    #[test]
    fn jpg_neut_only_extreme_blue() {
        // 镇安天空显示中位 (26,31,46): 触发, B 增益约 0.87
        let g = jpg_neut_gains([26.0, 31.0, 46.0], 0.6);
        assert!(g[0] > 1.0 && g[2] > 0.80 && g[2] < 0.92, "{:?}", g);
        // 正常夜空 (60,66,74) 不触发; strength 0 不触发
        assert_eq!(jpg_neut_gains([60.0, 66.0, 74.0], 0.6), [1.0; 3]);
        assert_eq!(jpg_neut_gains([26.0, 31.0, 46.0], 0.0), [1.0; 3]);
    }
    #[test]
    fn purity_mf_gate_prefers_psf_over_spike() {
        // 同峰高: σ=1.18 PSF 星 vs 单 px 尖峰, 背景带确定性伪噪声。
        let (w, h) = (128i32, 128i32);
        let mut lum = vec![0.004f32; (w * h) as usize];
        let mut seed = 12345u32;
        for v in lum.iter_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v += ((seed >> 16) as f32 / 65535.0 - 0.5) * 0.0016;
        }
        let amp = 0.004f32;
        for dy in -4..=4 {
            for dx in -4..=4 {
                let d2 = (dx * dx + dy * dy) as f32;
                lum[((32 + dy) * w + 32 + dx) as usize] += amp * (-d2 / (2.0 * 1.18 * 1.18)).exp();
            }
        }
        lum[(96 * w + 96) as usize] += amp;
        let gate = purity_mf_gate(&lum, w, h, 2.5, 4.0);
        let g_psf = gate[(32 * w + 32) as usize];
        let g_spike = gate[(96 * w + 96) as usize];
        assert!(g_psf > g_spike + 0.15, "psf={} spike={}", g_psf, g_spike);
        assert!(g_psf > 0.4, "psf={}", g_psf);
    }
}

#[cfg(test)]
mod phase1_edge_stride_tests {
    use crate::posts::edge_sample_stride;
    #[test]
    fn stride_keeps_legacy_until_cap_then_scales() {
        assert_eq!(edge_sample_stride(0), 3);
        assert_eq!(edge_sample_stride(200_000), 3);
        assert_eq!(edge_sample_stride(200_001), 6);
        assert_eq!(edge_sample_stride(1_000_000), 15);
        // 均匀样本量封顶约 20 万
        for cand in [200_001usize, 600_000, 5_000_000] {
            assert!(cand * 3 / edge_sample_stride(cand) <= 200_000);
        }
    }
}

#[cfg(test)]
mod hdr_tone_tests {
    use crate::posts::hdr_soft_cap;
    #[test]
    fn soft_cap_identity_below_240_and_monotonic_above() {
        assert_eq!(hdr_soft_cap(100.0), 100.0);
        assert_eq!(hdr_soft_cap(240.0), 240.0);
        let mut prev = 240.0;
        for y in [245.0, 255.0, 270.0, 300.0, 400.0] {
            let v = hdr_soft_cap(y);
            assert!(v > prev && v < 255.0, "y={} v={}", y, v);
            prev = v;
        }
        // 高光纹理层次: 255 与 270 原值差 15 级, 滚降后仍可分辨
        assert!(hdr_soft_cap(270.0) - hdr_soft_cap(255.0) > 2.0);
    }
}

#[cfg(test)]
mod purity_global_tests {
    use crate::posts::params;
    use crate::posts::{ds_bg_sub_k, gate_keep_factor, mf_sigma_for_fwhm, TONE_DS_ASINH_B};

    #[test]
    fn gate_keep_hard_vs_smoothstep() {
        // 现行硬截断: gate>=2/3 全关
        assert_eq!(gate_keep_factor(0.0, 1.5, false), 1.0);
        assert_eq!(gate_keep_factor(2.0 / 3.0, 1.5, false), 0.0);
        assert_eq!(gate_keep_factor(1.0, 1.5, false), 0.0);
        // global smoothstep: 全程平滑, 中点 0.5, 端点同硬式
        assert_eq!(gate_keep_factor(0.0, 1.5, true), 1.0);
        assert!((gate_keep_factor(0.5, 1.5, true) - 0.5).abs() < 1e-6);
        assert_eq!(gate_keep_factor(1.0, 1.5, true), 0.0);
        // 弱门区 smoothstep 保留更多平滑 (噪环收窄方向)
        assert!(gate_keep_factor(0.3, 1.5, true) > gate_keep_factor(0.3, 1.5, false));
        // 单调不增
        let mut prev = 1.0f32;
        for i in 0..=20 {
            let v = gate_keep_factor(i as f32 / 20.0, 1.5, true);
            assert!(v <= prev + 1e-6);
            prev = v;
        }
    }

    #[test]
    fn mf_sigma_fwhm_mapping() {
        // 无 fwhm 回现行 1.2 (grid_scale=1 时)
        assert!((mf_sigma_for_fwhm(None) - 1.2).abs() < 1e-9);
        assert!((mf_sigma_for_fwhm(Some(0.0)) - 1.2).abs() < 1e-9);
        assert!((mf_sigma_for_fwhm(Some(f32::NAN)) - 1.2).abs() < 1e-9);
        // fwhm 2.826 -> sigma 1.2; 宽 PSF 钳 2.0, 窄钳 0.6
        assert!((mf_sigma_for_fwhm(Some(2.826)) - 1.2).abs() < 1e-3);
        assert!((mf_sigma_for_fwhm(Some(9.0)) - 2.0).abs() < 1e-9);
        assert!((mf_sigma_for_fwhm(Some(1.0)) - 0.6).abs() < 1e-9);
    }

    #[test]
    fn ds_bg_sub_k_no_cliff_at_030() {
        // 审计 Phase3-2 的 k<0.30 悬崖已于 v68.41 平滑: 扫 rel
        // 全程 k 连续 (相邻步差有界), 且单调不增、钳 0.55。
        if std::env::var("SF_DS_BG_SUB").is_ok() {
            return;
        }
        let mut prev = ds_bg_sub_k(Some(0.0005));
        assert!(prev <= 0.55 + 1e-9);
        let mut rel = 0.001f64;
        while rel < 0.12 {
            let k = ds_bg_sub_k(Some(rel));
            assert!(k <= prev + 1e-9, "rel={rel} k={k} prev={prev}");
            assert!(prev - k < 0.02, "cliff at rel={rel}: {prev}->{k}");
            prev = k;
            rel *= 1.01;
        }
        assert_eq!(ds_bg_sub_k(Some(0.09)), 0.0);
    }

    #[test]
    fn v70_dead_defaults_unified() {
        // pxboost 单一默认 0 (门控与施加同值, 现状实际施加值)
        assert_eq!(params::ds_pxboost_eff(None), 0.0);
        assert_eq!(params::ds_pxboost_eff(Some(0.2)), 0.2);
        assert_eq!(params::ds_pxboost_eff(Some(2.0)), 1.0);
        // ASINH_B 单一基数 21; 亮天空 +2 为标定偏移;
        // env 显式值两读点同用、不加偏移 (与统一前逐字节相同)
        assert_eq!(params::ds_asinh_b_eff(None, false), 21.0);
        assert_eq!(params::ds_asinh_b_eff(None, true), 23.0);
        assert_eq!(params::ds_asinh_b_eff(Some(18.0), false), 18.0);
        assert_eq!(params::ds_asinh_b_eff(Some(18.0), true), 18.0);
        assert_eq!(params::DS_ASINH_B_DEFAULT, TONE_DS_ASINH_B);
    }

    #[test]
    fn s1_exceed_synthetic_peak_clamped() {
        // 合成锚点: 64x64 平坦 starless + 单 Moffat 星 (峰 200DN)
        let (w, h) = (64usize, 64usize);
        let mut rgb = vec![0.1f32; w*h*3];
        let starless = vec![0.1f32; w*h*3];
        for y in 0..h { for x in 0..w {
            let r2 = ((x as f32-32.0).powi(2) + (y as f32-32.0).powi(2));
            let v = (200.0/255.0) * (1.0 + r2/4.0).powf(-2.5);
            for c in 0..3 { rgb[(y*w+x)*3+c] += v; }
        }}
        let peak0 = rgb[(32*w+32)*3];
        let d = crate::posts::s1_exceed_apply(&mut rgb, &starless, w, h);
        assert!(d.effective, "reason={}", d.reason);
        assert_eq!(d.used, 1);
        // 峰值钳制: 中心不超原峰 (+1DN 容差)
        assert!(rgb[(32*w+32)*3] <= peak0 + 1.0/255.0,
            "peak {} -> {}", peak0, rgb[(32*w+32)*3]);
        assert!(d.changed_pct > 0.0);
        // changed 五键: any>=luma, 逐通道在 [0,any], diag 串齐键
        assert!(d.any_changed_pct >= d.changed_pct);
        for c in 0..3 {
            assert!(d.rgb_changed_pct[c] >= 0.0
                && d.rgb_changed_pct[c] <= d.any_changed_pct);
        }
        let s = d.to_diag_string();
        for k in ["any_changed=", "r_changed=", "g_changed=",
                  "b_changed=", "rgb_signed_mean_dn=",
                  "channel_def=any_rgb_gt1dn_per_pixel_total"] {
            assert!(s.contains(k), "diag 缺 {}: {}", k, s);
        }
    }
}
