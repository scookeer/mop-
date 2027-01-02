//! 合成星场确定性测试 (阶段 0 地基)。
//!
//! 不依赖任何外部数据: 固定种子的伪随机数生成器造出"已知答案"的星场,
//! 检验 检测器 / 对齐器 / 帧质量 三个核心环节。随提交在主机上自动跑 (见
//! .github/workflows/ci.yml)。
//!
//! 注意: 这些测试写于无法编译运行的环境, 第一次在构建机上跑若有红灯,
//! 先判断是"测试口径写错"还是"引擎真有问题" —— 失败信息里带了实测数字。
//! 坐标约定 (读 detector.rs 得到): 像素 i 的中心在 i+0.5 (边缘坐标系),
//! 检测质心按此约定输出; Transform::map 是 ref 坐标 -> target 坐标。

use sfengine::aligner::{accept_transform, align_refined, align_with_init, transform_reject_reason, PtMap, Transform};
use sfengine::detector::{detect, refine_centroid, Star, DEFAULT_THRESHOLD_COEFF};
use sfengine::quality::{measure, measure_fwhm, plan, QOptions, QG_X, QG_Y};

// ---------------- 确定性伪随机 (xorshift64*) ----------------
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1)
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn uniform(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.uniform()
    }
    fn gauss(&mut self) -> f64 {
        let u1 = self.uniform().max(1e-12);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

/// (cx, cy, 峰值幅度), 互相至少 min_sep 像素。
fn random_stars(
    rng: &mut Rng,
    n: usize,
    w: i32,
    h: i32,
    margin: f64,
    amp: (f64, f64),
    min_sep: f64,
) -> Vec<(f64, f64, f64)> {
    let mut out: Vec<(f64, f64, f64)> = Vec::new();
    let mut guard = 0;
    while out.len() < n && guard < n * 400 {
        guard += 1;
        let x = rng.range(margin, w as f64 - margin);
        let y = rng.range(margin, h as f64 - margin);
        if out.iter().any(|s| (s.0 - x).hypot(s.1 - y) < min_sep) {
            continue;
        }
        out.push((x, y, rng.range(amp.0, amp.1)));
    }
    out
}

fn render(
    w: i32,
    h: i32,
    stars: &[(f64, f64, f64)],
    sigma: f64,
    bg: f32,
    noise: f64,
    rng: &mut Rng,
) -> Vec<f32> {
    let mut g = vec![0f32; (w * h) as usize];
    for v in g.iter_mut() {
        *v = bg + (noise * rng.gauss()) as f32;
    }
    let r = (sigma * 5.0).ceil() as i32;
    for &(cx, cy, amp) in stars {
        let x0 = ((cx - r as f64).floor() as i32).max(0);
        let x1 = ((cx + r as f64).ceil() as i32).min(w - 1);
        let y0 = ((cy - r as f64).floor() as i32).max(0);
        let y1 = ((cy + r as f64).ceil() as i32).min(h - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = (x as f64 + 0.5) - cx;
                let dy = (y as f64 + 0.5) - cy;
                g[(y * w + x) as usize] +=
                    (amp * (-(dx * dx + dy * dy) / (2.0 * sigma * sigma)).exp()) as f32;
            }
        }
    }
    for v in g.iter_mut() {
        *v = v.clamp(0.0, 255.0);
    }
    g
}

fn to_star(x: f64, y: f64, amp: f64) -> Star {
    Star { x: x as f32, y: y as f32, value: (amp * 100.0) as f32, peak: amp as f32, area: 12 }
}

fn percentile(v: &mut Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    let k = (((v.len() - 1) as f64) * p).round() as usize;
    v[k]
}

// ---------------- 1. 检测器: 召回率与位置精度 ----------------
#[test]
fn detector_finds_injected_stars_with_subpixel_accuracy() {
    let (w, h) = (640, 480);
    let mut rng = Rng::new(7);
    let stars = random_stars(&mut rng, 60, w, h, 24.0, (90.0, 220.0), 18.0);
    let img = render(w, h, &stars, 1.5, 40.0, 1.5, &mut rng);
    let det = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);

    let bright: Vec<&(f64, f64, f64)> = stars.iter().filter(|s| s.2 >= 120.0).collect();
    assert!(bright.len() >= 20, "测试自身: 亮星样本太少 {}", bright.len());
    let mut errs: Vec<f64> = Vec::new();
    let mut hit = 0usize;
    for s in &bright {
        let best = det
            .stars
            .iter()
            .map(|d| ((d.x as f64) - s.0).hypot((d.y as f64) - s.1))
            .fold(f64::MAX, f64::min);
        if best <= 2.0 {
            hit += 1;
            errs.push(best);
        }
    }
    let recall = hit as f64 / bright.len() as f64;
    assert!(
        recall >= 0.9,
        "亮星召回率 {:.2} ({}/{}), 检测到 {} 颗, level={}",
        recall,
        hit,
        bright.len(),
        det.stars.len(),
        det.level
    );
    let med = percentile(&mut errs, 0.5);
    assert!(med < 0.5, "位置误差中位数 {:.3}px 过大", med);
    assert!(
        det.stars.len() <= stars.len() * 2,
        "疑似大量噪声误检: 检测 {} 颗 / 注入 {} 颗",
        det.stars.len(),
        stars.len()
    );
}

// ---------------- 2. 对齐器: 恢复已知的旋转+缩放+平移 ----------------
fn true_map(x: f64, y: f64, w: f64, h: f64) -> (f64, f64) {
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (th, s) = (0.0035f64, 1.0002f64);
    let (tx, ty) = (23.4f64, -17.9f64);
    let (dx, dy) = (x - cx, y - cy);
    (
        s * (th.cos() * dx - th.sin() * dy) + cx + tx,
        s * (th.sin() * dx + th.cos() * dy) + cy + ty,
    )
}

#[test]
fn aligner_recovers_known_rotation_scale_translation() {
    let (w, h) = (6000, 4000);
    let mut rng = Rng::new(11);
    let mut base = random_stars(&mut rng, 160, w, h, 0.0, (20.0, 255.0), 30.0);
    base.sort_by(|a, b| b.2.total_cmp(&a.2));
    let refs: Vec<Star> = base.iter().map(|s| to_star(s.0, s.1, s.2)).collect();

    // 目标帧: 真变换 + 0.08px 抖动, 漏检 8%, 加 6 颗伪星, 出界的丢掉
    let mut tg: Vec<(f64, f64, f64)> = Vec::new();
    for s in &base {
        if rng.uniform() < 0.08 {
            continue;
        }
        let (tx, ty) = true_map(s.0, s.1, w as f64, h as f64);
        let (jx, jy) = (tx + 0.08 * rng.gauss(), ty + 0.08 * rng.gauss());
        if jx < 0.0 || jy < 0.0 || jx >= w as f64 || jy >= h as f64 {
            continue;
        }
        tg.push((jx, jy, s.2));
    }
    for _ in 0..6 {
        tg.push((rng.range(0.0, w as f64), rng.range(0.0, h as f64), rng.range(15.0, 25.0)));
    }
    tg.sort_by(|a, b| b.2.total_cmp(&a.2));
    let targets: Vec<Star> = tg.iter().map(|s| to_star(s.0, s.1, s.2)).collect();

    let tf = align_refined(&refs, &targets, w, h, false).expect("对齐失败: 返回 None");
    assert!(
        accept_transform(&tf, refs.len(), targets.len()),
        "验收门拒绝了正确变换: pairs={} med_resid={:.3} val_med={:.3} val_frac2={:.3}",
        tf.pair_count,
        tf.median_residual,
        tf.val_median,
        tf.val_frac2
    );
    let mut errs: Vec<f64> = Vec::new();
    for s in &base {
        let (ex, ey) = true_map(s.0, s.1, w as f64, h as f64);
        if ex < 0.0 || ey < 0.0 || ex >= w as f64 || ey >= h as f64 {
            continue;
        }
        let (mx, my) = tf.map(s.0, s.1);
        errs.push((mx - ex).hypot(my - ey));
    }
    assert!(errs.len() > 100, "测试自身: 可评估星太少 {}", errs.len());
    let med = percentile(&mut errs.clone(), 0.5);
    let p90 = percentile(&mut errs, 0.9);
    assert!(med < 0.3, "对齐残差中位数 {:.3}px (要求 < 0.3)", med);
    assert!(p90 < 1.0, "对齐残差 P90 {:.3}px (要求 < 1.0)", p90);
}

// ---------------- 3. 对齐器: 无关星表不得被接受 ----------------
#[test]
fn aligner_rejects_unrelated_star_fields() {
    let (w, h) = (6000, 4000);
    let mut rng = Rng::new(23);
    let mut a = random_stars(&mut rng, 150, w, h, 0.0, (20.0, 255.0), 30.0);
    let mut b = random_stars(&mut rng, 150, w, h, 0.0, (20.0, 255.0), 30.0);
    a.sort_by(|x, y| y.2.total_cmp(&x.2));
    b.sort_by(|x, y| y.2.total_cmp(&x.2));
    let ra: Vec<Star> = a.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    let rb: Vec<Star> = b.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    if let Some(tf) = align_refined(&ra, &rb, w, h, false) {
        assert!(
            !accept_transform(&tf, ra.len(), rb.len()),
            "两组无关星表竟被接受: pairs={} med_resid={:.3}",
            tf.pair_count,
            tf.median_residual
        );
    }
}

// ---------------- 4. 帧质量: 宽度估计随模糊单调, 且比值不被压缩过头 ----------------
#[test]
fn fwhm_estimate_tracks_blur_without_over_compression() {
    let (w, h) = (640, 480);
    let mut rng = Rng::new(31);
    let stars = random_stars(&mut rng, 45, w, h, 24.0, (100.0, 200.0), 24.0);
    let mut fw = Vec::new();
    for &sigma in &[1.5f64, 2.2, 3.0] {
        let img = render(w, h, &stars, sigma, 40.0, 1.5, &mut rng);
        let det = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);
        let f = measure_fwhm(&img, w, h, &det.stars);
        assert!(f > 0.0, "σ={} 时无法估计宽度 (检测 {} 颗)", sigma, det.stars.len());
        fw.push(f as f64);
    }
    assert!(fw[0] < fw[1] && fw[1] < fw[2], "宽度估计不单调: {:?}", fw);
    // 真实宽度比 2.0 (σ 1.5 -> 3.0); 估计器压缩后仍应 > 1.6, 否则剔帧阈值形同虚设
    assert!(fw[2] / fw[0] > 1.6, "σ 加倍时宽度比仅 {:.2}: {:?}", fw[2] / fw[0], fw);
}

// ---------------- 5. 帧质量: 端到端识别云遮帧与糊帧 ----------------
#[test]
fn quality_plan_rejects_cloudy_and_blurry_frames_end_to_end() {
    let (w, h) = (640, 480);
    let mut rng = Rng::new(41);
    let stars = random_stars(&mut rng, 60, w, h, 24.0, (100.0, 220.0), 18.0);
    let n = 9usize;
    let mut quals = Vec::new();
    for i in 0..n {
        let img = match i {
            // 云遮: 只剩约 15% 的星
            3 => render(w, h, &stars[..9], 1.5, 48.0, 1.5, &mut rng),
            // 失焦/抖动: 星点宽度加倍
            6 => render(w, h, &stars, 3.3, 40.0, 1.5, &mut rng),
            _ => render(w, h, &stars, 1.5, 40.0, 1.5, &mut rng),
        };
        let det = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);
        quals.push(measure(&img, None, None, w, h, Vec::new(), &det.stars, det.sigma_robust));
    }
    let sky = vec![true; (QG_X * QG_Y) as usize];
    let o = QOptions { reject: true, weight: false, normalize: false, exposure_match: false, hdr: false, frame_ev: &[] };
    let p = plan(&quals, &sky, &o, 1.0, &|i| format!("第{}张", i + 1));
    let ids: Vec<i32> = p.rejected.iter().map(|x| x.0).collect();
    assert_eq!(ids, vec![3, 6], "剔帧结果不符; 报告:\n{}", p.note);
}

// ---------------- 6. 帧质量: 实机量级的噪声下, 宽度估计必须接近真值 ----------------
// 回归: 旧估计器 (减背景后截 0 的矩) 在实机 66 帧上恒读 8.5–9.4 px, 恰为 13×13 窗内
// 纯噪声的矩宽, 对失焦没有分辨力。这里用高噪声 + 背景梯度 + 较暗的星复现该场景。
#[test]
fn fwhm_estimate_is_accurate_under_realistic_noise() {
    let (w, h) = (800, 600);
    let mut rng = Rng::new(77);
    let stars = random_stars(&mut rng, 120, w, h, 24.0, (45.0, 130.0), 20.0);
    let mut est = Vec::new();
    for &sigma in &[1.2f64, 1.8, 2.6] {
        let mut img = render(w, h, &stars, sigma, 30.0, 5.0, &mut rng);
        for y in 0..h {
            for x in 0..w {
                img[(y * w + x) as usize] += 12.0 * (x as f32 / w as f32) + 8.0 * (y as f32 / h as f32);
            }
        }
        let det = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);
        let f = measure_fwhm(&img, w, h, &det.stars) as f64;
        let truth = 2.3548 * sigma;
        assert!(f > 0.0, "σ={} 时无法估计 (检测 {} 颗)", sigma, det.stars.len());
        assert!(
            (f / truth - 1.0).abs() < 0.2,
            "σ={}: 估计 {:.2} px, 真值 {:.2} px, 偏差 {:+.0}%",
            sigma,
            f,
            truth,
            (f / truth - 1.0) * 100.0
        );
        est.push(f);
    }
    assert!(est[2] / est[0] > 1.8, "σ 1.2→2.6 (真值比 2.17), 估计比仅 {:.2}: {:?}", est[2] / est[0], est);
}

// ---------------- 7. 帧质量: 半尺寸代理 (欠采样, σ≈0.65 px) + 拉伸下仍有分辨力 ----------------
// 实机检测在 2048 上限的代理图上做, 真实 FWHM 只有约 1.5 px, 且代理灰度经过色调拉伸。
// 失焦 (FWHM 翻倍) 必须读成 >1.8×, 否则 1.6× 的剔帧阈值在实机上永远触发不了。
#[test]
fn fwhm_estimate_discriminates_blur_on_undersampled_stretched_proxy() {
    let (w, h) = (1000i32, 800i32);
    let mut placer = Rng::new(5);
    let base = random_stars(&mut placer, 150, w, h, 20.0, (0.0, 1.0), 25.0);
    for &gamma in &[1.0f64, 0.5] {
        let mut est = Vec::new();
        for &sigma in &[0.65f64, 1.1, 1.3] {
            let mut rng = Rng::new(9);
            let mut img = vec![0f32; (w * h) as usize];
            for v in img.iter_mut() {
                *v = (150.0 + 25.0 * rng.gauss()) as f32;
            }
            for &(cx, cy, u) in &base {
                // 峰值 30..~4700 (线性), 模糊时总流量不变
                let amp = 30f64.powf(1.0 + u * 2.2) * (0.65 / sigma) * (0.65 / sigma);
                for y in (cy as i32 - 10)..(cy as i32 + 11) {
                    for x in (cx as i32 - 10)..(cx as i32 + 11) {
                        let dx = x as f64 + 0.5 - cx;
                        let dy = y as f64 + 0.5 - cy;
                        img[(y * w + x) as usize] +=
                            (amp * (-(dx * dx + dy * dy) / (2.0 * sigma * sigma)).exp()) as f32;
                    }
                }
            }
            for v in img.iter_mut() {
                *v = (255.0 * (*v as f64 / 6000.0).clamp(0.0, 1.0).powf(gamma)) as f32;
            }
            let det = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);
            let f = measure_fwhm(&img, w, h, &det.stars) as f64;
            assert!(f > 0.0, "γ={} σ={} 无法估计", gamma, sigma);
            est.push(f);
        }
        assert!(est[1] / est[0] > 1.5, "γ={}: 1.7× 模糊只读到 {:.2}×: {:?}", gamma, est[1] / est[0], est);
        assert!(est[2] / est[0] > 1.8, "γ={}: 2× 模糊只读到 {:.2}×: {:?}", gamma, est[2] / est[0], est);
        if gamma == 1.0 {
            let truth = 2.3548 * 0.65;
            assert!((est[0] / truth - 1.0).abs() < 0.15, "线性下估计 {:.2} 偏离真值 {:.2}", est[0], truth);
        }
    }
}

// ---------------- 9. 分区对齐残差: 能暴露只发生在边缘的系统误差 ----------------
#[test]
fn region_residuals_expose_edge_only_misalignment() {
    use sfengine::aligner::{region_residuals, Transform};
    let (w, h) = (900, 1200);
    let mut rng = Rng::new(123);
    let stars = random_stars(&mut rng, 400, w, h, 10.0, (50.0, 200.0), 18.0);
    let ref_stars: Vec<Star> = stars.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    // 目标帧: 与参考恒等, 但沿 y 方向有随 y 线性增大的横向偏移 (顶部 0 px, 底部 6 px)
    let tgt: Vec<Star> = stars
        .iter()
        .map(|s| to_star(s.0 + 6.0 * (s.1 / h as f64), s.1, s.2))
        .collect();
    let tf = Transform::from_affine([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    let r = region_residuals(&ref_stars, &tgt, &tf, w, h, 3, 3);
    assert_eq!(r.len(), 9);
    let top: f64 = r[0..3].iter().cloned().fold(f64::NAN, f64::min);
    let bottom_min: f64 = r[6..9].iter().cloned().fold(f64::INFINITY, f64::min);
    assert!(r.iter().all(|x| x.is_finite()), "样本应足够: {:?}", r);
    assert!(top < 2.5, "顶行残差应小: {:?}", r);
    assert!(bottom_min > 4.0, "底行残差应大 (注入 ~5-6 px): {:?}", r);
}


// ---------------- 10. 质心精修: 高斯加权迭代 vs 阈值连通域亮度加权 ----------------
// 对齐残差有 ~0.37 px 的底 (全分辨率), 怀疑是质心精度而非匹配/模型。
// 这里用代理图量级的参数 (σ≈1.1 px, 暗星为主, 含噪声) 量化两种质心的误差。
#[test]
fn refined_centroid_is_more_accurate_than_flood_centroid() {
    let (w, h) = (1024, 768);
    let mut rng = Rng::new(31);
    let stars = random_stars(&mut rng, 400, w, h, 16.0, (25.0, 200.0), 14.0);
    let sigma = 1.1;
    let img = render(w, h, &stars, sigma, 40.0, 3.0, &mut rng);
    let det = detect(&img, w, h, DEFAULT_THRESHOLD_COEFF);
    let (mut e_old, mut e_new) = (Vec::new(), Vec::new());
    for s in &stars {
        let Some(d) = det
            .stars
            .iter()
            .filter(|d| ((d.x as f64) - s.0).hypot((d.y as f64) - s.1) < 2.5)
            .min_by(|a, b| {
                let da = ((a.x as f64) - s.0).hypot((a.y as f64) - s.1);
                let db = ((b.x as f64) - s.0).hypot((b.y as f64) - s.1);
                da.total_cmp(&db)
            })
        else {
            continue;
        };
        let Some((rx, ry)) = refine_centroid(&img, w, h, d.x, d.y, sigma as f32) else {
            continue;
        };
        e_old.push(((d.x as f64) - s.0).hypot((d.y as f64) - s.1));
        e_new.push(((rx as f64) - s.0).hypot((ry as f64) - s.1));
    }
    assert!(e_old.len() >= 150, "匹配到的星太少: {}", e_old.len());
    let (mo, mn) = (percentile(&mut e_old.clone(), 0.5), percentile(&mut e_new.clone(), 0.5));
    let (po, pn) = (percentile(&mut e_old, 0.9), percentile(&mut e_new, 0.9));
    println!("质心误差 px: 旧 中位 {:.3} / p90 {:.3}; 精修 中位 {:.3} / p90 {:.3}; n={}", mo, po, mn, pn, e_new.len());
    assert!(mn < 0.8 * mo, "精修中位误差 {:.3} 未明显优于旧 {:.3}", mn, mo);
    assert!(pn <= po, "精修 p90 {:.3} 劣于旧 {:.3}", pn, po);
}

// ---------------- 边缘高阶畸变: 细局部场应把画面边带对上 ----------------
#[test]
fn aligner_fixes_high_order_edge_distortion() {
    let (w, h) = (3072, 4096);
    let (wf, hf) = (w as f64, h as f64);
    let mut rng = Rng::new(77);
    let mut base = random_stars(&mut rng, 900, w, h, 0.0, (20.0, 255.0), 30.0);
    base.sort_by(|a, b| b.2.total_cmp(&a.2));
    let refs: Vec<Star> = base.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    // 小刚体变换 + 只在底部边缘起作用的六次畸变 (整幅三阶多项式拟合不了)
    let tmap = |x: f64, y: f64| -> (f64, f64) {
        let (c, s) = (0.0008f64.cos(), 0.0008f64.sin());
        let (cx, cy) = (wf / 2.0, hf / 2.0);
        let (dx, dy) = (x - cx, y - cy);
        let v = (y / hf - 0.5) * 2.0;
        let e = if v > 0.0 { 5.0 * v.powi(8) } else { 0.0 };
        (cx + c * dx - s * dy + 12.0, cy + s * dx + c * dy + 7.0 + e)
    };
    let mut tg: Vec<(f64, f64, f64)> = Vec::new();
    for s in &base {
        let (tx, ty) = tmap(s.0, s.1);
        let (jx, jy) = (tx + 0.08 * rng.gauss(), ty + 0.08 * rng.gauss());
        if jx < 0.0 || jy < 0.0 || jx >= wf || jy >= hf {
            continue;
        }
        tg.push((jx, jy, s.2));
    }
    tg.sort_by(|a, b| b.2.total_cmp(&a.2));
    let targets: Vec<Star> = tg.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    let tf = align_refined(&refs, &targets, w, h, true).expect("对齐失败");
    let mut errs: Vec<f64> = Vec::new();
    for s in &base {
        if s.1 < hf * 0.93 {
            continue;
        }
        let (ex, ey) = tmap(s.0, s.1);
        if ex < 0.0 || ey < 0.0 || ex >= wf || ey >= hf {
            continue;
        }
        let (mx, my) = tf.map(s.0, s.1);
        errs.push((mx - ex).hypot(my - ey));
    }
    assert!(errs.len() > 20, "测试自身: 底部边带星太少 {}", errs.len());
    let med = percentile(&mut errs, 0.5);
    assert!(med < 1.0, "底部边带残差中位数 {:.3}px (要求 < 1.0)", med);
}

// ---------------- 序列累计漂移: 越往后帧偏离参考帧越远, 仍应被接受 ----------------
// 真机日志 (9 张, 末帧被跳过) 显示对齐残差、边带匹配率随拍摄顺序单调恶化。
// 这里用"每帧多转一点 + 缩放漂移 + 径向畸变逐帧增长"的合成序列, 要求:
//   (1) 每一帧都能被直接对齐接受; (2) 全图实际误差中位 < 0.5px、P90 < 1.5px。
#[test]
fn aligner_accepts_progressive_drift_across_a_sequence() {
    let (w, h) = (3072, 4096);
    let (wf, hf) = (w as f64, h as f64);
    let mut rng = Rng::new(2026);
    let mut base = random_stars(&mut rng, 870, w, h, 0.0, (20.0, 255.0), 25.0);
    base.sort_by(|a, b| b.2.total_cmp(&a.2));
    let refs: Vec<Star> = base.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    let rmax = (wf / 2.0).hypot(hf / 2.0);

    for k in 1..=8 {
        let kf = k as f64;
        let th = 0.0016 * kf; // 每帧约 0.09°, 末帧 ≈0.73°
        let sc = 1.0 + 0.0003 * kf;
        let (tx, ty) = (6.0 * kf, -4.0 * kf);
        let k1 = 0.35 * kf; // 边角处额外径向位移 (px), 逐帧增长
        let tmap = move |x: f64, y: f64| -> (f64, f64) {
            let (cx, cy) = (wf / 2.0, hf / 2.0);
            let (dx, dy) = (x - cx, y - cy);
            let (c, s) = (th.cos(), th.sin());
            let (rx, ry) = (sc * (c * dx - s * dy), sc * (s * dx + c * dy));
            let r = dx.hypot(dy) / rmax;
            let rad = k1 * r * r * r;
            let n = (dx.hypot(dy)).max(1.0);
            (cx + rx + tx + rad * dx / n, cy + ry + ty + rad * dy / n)
        };
        let mut tg: Vec<(f64, f64, f64)> = Vec::new();
        for s in &base {
            if rng.uniform() < 0.05 {
                continue;
            }
            let (px, py) = tmap(s.0, s.1);
            let (jx, jy) = (px + 0.10 * rng.gauss(), py + 0.10 * rng.gauss());
            if jx < 0.0 || jy < 0.0 || jx >= wf || jy >= hf {
                continue;
            }
            tg.push((jx, jy, s.2));
        }
        for _ in 0..8 {
            tg.push((rng.range(0.0, wf), rng.range(0.0, hf), rng.range(15.0, 25.0)));
        }
        tg.sort_by(|a, b| b.2.total_cmp(&a.2));
        let targets: Vec<Star> = tg.iter().map(|s| to_star(s.0, s.1, s.2)).collect();

        let tf = align_refined(&refs, &targets, w, h, true)
            .unwrap_or_else(|| panic!("第 {} 帧: 直接对齐返回 None", k));
        if let Some(why) = sfengine::aligner::transform_reject_reason(&tf, refs.len(), targets.len()) {
            panic!("第 {} 帧被验收门拒绝: {}", k, why);
        }
        let mut errs: Vec<f64> = Vec::new();
        for s in &base {
            let (ex, ey) = tmap(s.0, s.1);
            if ex < 0.0 || ey < 0.0 || ex >= wf || ey >= hf {
                continue;
            }
            let (mx, my) = tf.map(s.0, s.1);
            errs.push((mx - ex).hypot(my - ey));
        }
        let med = percentile(&mut errs.clone(), 0.5);
        let p90 = percentile(&mut errs, 0.9);
        assert!(med < 0.5, "第 {} 帧: 全图误差中位 {:.3}px (要求 < 0.5)", k, med);
        assert!(p90 < 1.5, "第 {} 帧: 全图误差 P90 {:.3}px (要求 < 1.5)", k, p90);
    }
}

// 诊断用 (忽略): 单次 align_refined 的耗时 — 成功配对 vs 配不上的星表。
// cargo test --release --test synthetic align_cost_probe -- --ignored --nocapture
#[test]
#[ignore]
fn align_cost_probe() {
    let (w, h) = (3072, 4096);
    let (wf, hf) = (w as f64, h as f64);
    let mut rng = Rng::new(7);
    let mut base = random_stars(&mut rng, 870, w, h, 0.0, (20.0, 255.0), 25.0);
    base.sort_by(|a, b| b.2.total_cmp(&a.2));
    let refs: Vec<Star> = base.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    // 成功: 平移 + 小旋转
    let (c, s_) = (0.01f64.cos(), 0.01f64.sin());
    let mut tg: Vec<(f64, f64, f64)> = base
        .iter()
        .map(|s| {
            let (dx, dy) = (s.0 - wf / 2.0, s.1 - hf / 2.0);
            (wf / 2.0 + c * dx - s_ * dy + 8.0, hf / 2.0 + s_ * dx + c * dy - 5.0, s.2)
        })
        .collect();
    tg.sort_by(|a, b| b.2.total_cmp(&a.2));
    let ok_t: Vec<Star> = tg.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    let t0 = std::time::Instant::now();
    let r = align_refined(&refs, &ok_t, w, h, true);
    println!("成功配对: {:?}  耗时 {:.2}s", r.is_some(), t0.elapsed().as_secs_f64());
    // 失败: 完全不同的星表
    let mut rng2 = Rng::new(99);
    let mut other = random_stars(&mut rng2, 870, w, h, 0.0, (20.0, 255.0), 25.0);
    other.sort_by(|a, b| b.2.total_cmp(&a.2));
    let bad_t: Vec<Star> = other.iter().map(|s| to_star(s.0, s.1, s.2)).collect();
    let t0 = std::time::Instant::now();
    let r = align_refined(&refs, &bad_t, w, h, true);
    println!("配不上: {:?}  耗时 {:.2}s", r.is_some(), t0.elapsed().as_secs_f64());
}

// 诊断用 (忽略): 95 帧 × 22 s 的地球自转序列 (绕天极旋转, 直线投影, 焦距 ~2500px),
// 复现 "前 N 帧可对齐、之后整段失败" 的断崖。输出每帧走了直接对齐还是链式救援以及失败原因。
// cargo test --release --test synthetic chain_sim_95_frames -- --ignored --nocapture
#[test]
#[ignore]
fn chain_sim_95_frames() {
    let (w, h) = (3072, 4096);
    let (wf, hf) = (w as f64, h as f64);
    let (cx, cy) = (wf / 2.0, hf / 2.0);
    let f = std::env::var("SIM_FOCAL").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(2500.0);
    let deg_per_frame = std::env::var("SIM_DEG").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.092);
    let nframes: usize = 95;
    // 极点在画面外上方 (像素坐标)
    let (px, py) = (cx + 400.0, cy - 3200.0);
    let (ax, ay, az) = {
        let (x, y, z) = ((px - cx) / f, (py - cy) / f, 1.0f64);
        let n = (x * x + y * y + z * z).sqrt();
        (x / n, y / n, z / n)
    };
    let mut rng = Rng::new(31337);
    // 在比画面大得多的范围里撒星, 保证旋转后有星补进来
    let (bw, bh) = (w * 3, h * 3);
    let mut big = random_stars(&mut rng, 12000, bw, bh, 0.0, (20.0, 255.0), 20.0);
    for s in big.iter_mut() {
        s.0 -= wf;
        s.1 -= hf;
    }
    let project = |x: f64, y: f64, th: f64| -> Option<(f64, f64)> {
        let (vx, vy, vz) = ((x - cx) / f, (y - cy) / f, 1.0f64);
        let (c, s) = (th.cos(), th.sin());
        let dot = ax * vx + ay * vy + az * vz;
        let (kx, ky, kz) = (ay * vz - az * vy, az * vx - ax * vz, ax * vy - ay * vx);
        let rx = vx * c + kx * s + ax * dot * (1.0 - c);
        let ry = vy * c + ky * s + ay * dot * (1.0 - c);
        let rz = vz * c + kz * s + az * dot * (1.0 - c);
        if rz <= 0.05 {
            return None;
        }
        Some((cx + f * rx / rz, cy + f * ry / rz))
    };
    let frame_stars = |k: usize, rng: &mut Rng| -> Vec<Star> {
        let th = (deg_per_frame * k as f64).to_radians();
        let mut v: Vec<(f64, f64, f64)> = Vec::new();
        for s in &big {
            if k > 0 && rng.uniform() < 0.05 {
                continue;
            }
            if let Some((x, y)) = project(s.0, s.1, th) {
                let (jx, jy) = (x + 0.10 * rng.gauss(), y + 0.10 * rng.gauss());
                if jx >= 0.0 && jy >= 0.0 && jx < wf && jy < hf {
                    v.push((jx, jy, s.2));
                }
            }
        }
        v.sort_by(|a, b| b.2.total_cmp(&a.2));
        v.truncate(880);
        v.iter().map(|s| to_star(s.0, s.1, s.2)).collect()
    };
    let refs = frame_stars(0, &mut rng);
    println!("参考帧星数 {}", refs.len());
    struct Anc {
        idx: usize,
        stars: Vec<Star>,
        tf: Transform,
    }
    let mut anchors: Vec<Anc> = Vec::new();
    let mut first_fail: Option<usize> = None;
    let mut n_ok = 0;
    let mut late_max_resid = 0.0f64;
    for k in 1..nframes {
        let tg = frame_stars(k, &mut rng);
        let mut how;
        let mut got: Option<Transform> = None;
        let t0 = std::time::Instant::now();
        if let Some(tf) = align_refined(&refs, &tg, w, h, true) {
            match transform_reject_reason(&tf, refs.len(), tg.len()) {
                None => {
                    how = "直接".into();
                    got = Some(tf);
                }
                Some(why) => how = format!("直接被拒:{}", why),
            }
        } else {
            how = "直接失败".into();
        }
        if got.is_none() {
            let mut cand: Vec<&Anc> = anchors.iter().collect();
            cand.sort_by_key(|a| ((a.idx as i64 - k as i64).abs(), a.idx));
            cand.truncate(12);
            let (mut pf, mut cn, mut cr) = (0, 0, 0);
            let mut last = String::new();
            for a in cand {
                match align_refined(&a.stars, &tg, w, h, true) {
                    None => pf += 1,
                    Some(pt) => {
                        let init = PtMap::Comp(Some(Box::new(a.tf.clone())), Box::new(pt));
                        match align_with_init(&refs, &tg, w, h, Some(init), true) {
                            None => {
                                cn += 1;
                                last = sfengine::aligner::take_last_reject().unwrap_or_default();
                            }
                            Some(tf) => match transform_reject_reason(&tf, refs.len(), tg.len()) {
                                None => {
                                    how = format!("链式(锚点{})", a.idx);
                                    got = Some(tf);
                                    break;
                                }
                                Some(why) => {
                                    cr += 1;
                                    last = why;
                                }
                            },
                        }
                    }
                }
            }
            if got.is_none() && std::env::var("SIM_DEBUG").is_ok() {
                for a in anchors.iter().rev().take(3) {
                    if let Some(pt) = align_refined(&a.stars, &tg, w, h, true) {
                        let init = PtMap::Comp(Some(Box::new(a.tf.clone())), Box::new(pt.clone()));
                        let mut d: Vec<f64> = Vec::new();
                        for r in refs.iter().take(600) {
                            let (mx, my) = init.apply(r.x as f64, r.y as f64);
                            let mut best = f64::INFINITY;
                            for t in &tg {
                                let dd = (t.x as f64 - mx).hypot(t.y as f64 - my);
                                if dd < best {
                                    best = dd;
                                }
                            }
                            d.push(best);
                        }
                        d.sort_by(|a, b| a.total_cmp(b));
                        let within = |r: f64| d.iter().filter(|&&v| v < r).count();
                        // 只用锚点->目标的两两变换 + 锚点自身变换分别检查
                        let mut d2: Vec<f64> = Vec::new();
                        for r in a.stars.iter().take(600) {
                            let (mx, my) = pt.map(r.x as f64, r.y as f64);
                            let mut best = f64::INFINITY;
                            for t in &tg {
                                best = best.min((t.x as f64 - mx).hypot(t.y as f64 - my));
                            }
                            d2.push(best);
                        }
                        d2.sort_by(|a, b| a.total_cmp(b));
                        let mut d3: Vec<f64> = Vec::new();
                        for r in refs.iter().take(600) {
                            let (mx, my) = a.tf.map(r.x as f64, r.y as f64);
                            let mut best = f64::INFINITY;
                            for t in &a.stars {
                                best = best.min((t.x as f64 - mx).hypot(t.y as f64 - my));
                            }
                            d3.push(best);
                        }
                        d3.sort_by(|a, b| a.total_cmp(b));
                        println!(
                            "  [调试 帧{} 锚点{}] 合成映射: 中位{:.1}px <36px:{}/600 <6px:{}/600 | 两两变换(锚->目标)中位{:.2} | 锚点自身(参考->锚)中位{:.2}",
                            k, a.idx, d[d.len() / 2], within(36.0), within(6.0), d2[d2.len() / 2], d3[d3.len() / 2]
                        );
                    }
                }
            }
            if got.is_none() {
                how = format!("{} → 失败 [配对失败{} / 合成无结果{} / 合成被拒{} {}]", how, pf, cn, cr, last);
            }
        }
        let dt = t0.elapsed().as_secs_f64();
        match got {
            Some(tf) => {
                n_ok += 1;
                if k >= 70 {
                    late_max_resid = late_max_resid.max(tf.median_residual as f64);
                }
                if k % 5 == 0 || k > 60 {
                    println!("帧{:2} {} 残差{:.2} val_med{:.2} frac2 {:.2} 耗时{:.1}s", k, how, tf.median_residual, tf.val_median, tf.val_frac2, dt);
                }
                anchors.push(Anc { idx: k, stars: tg, tf });
            }
            None => {
                if first_fail.is_none() {
                    first_fail = Some(k);
                }
                println!("帧{:2} {} 耗时{:.1}s", k, how, dt);
            }
        }
    }
    println!("成功 {} / {}; 首个失败帧 {:?}", n_ok, nframes - 1, first_fail);
    if std::env::var("SIM_DEG").is_err() {
        assert!(first_fail.is_none(), "默认参数 (0.092°/帧) 下 95 帧应全部对齐, 首个失败帧 {:?}", first_fail);
        // v67.4.8: 后段帧不得因精修阶段被健全性门拦下而退化到 ~0.8 px (真机 72 帧起的现象)
        assert!(late_max_resid < 0.6, "后段帧残差退化: {:.2}", late_max_resid);
    }
}
